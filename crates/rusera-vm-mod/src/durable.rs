//! `RUSERD01` durable interaction checkpoint codec + CRC32
//! (`DurableInteractionRuntime.kt:203-453`).
//!
//! The on-storage form is a lowercase hex string of:
//! `"RUSERD01" | i32 formatVersion=1 | i32 dataVersion | context | story |
//! frames | selections | i32 crc32(payload)`. Decoding validates the checksum,
//! every bound, the story shape and the cursor/selections invariant before
//! returning a value.

use std::collections::{BTreeMap, HashSet};

use crate::binary::{Reader, Writer};
use crate::error::{ErrorKind, ModCompatError};
use crate::utf16::JStr;

pub const STORAGE_KEY: &str = "__rusera.durable-story.v1";
pub const MAGIC: &[u8; 8] = b"RUSERD01";
pub const FORMAT_VERSION: i32 = 1;
pub const MAX_DEPTH: usize = 32;
pub const MAX_FRAMES: usize = MAX_DEPTH + 1;
pub const MAX_NODES: usize = 4096;
pub const MAX_CHOICES: usize = 32;
pub const MAX_TARGETS: usize = 256;
pub const MAX_ENCODED_CHARS: usize = 65_535;
pub const MAX_KEY_LENGTH: usize = 64;

/// CRC32 (IEEE 802.3, reflected polynomial 0xEDB88320) as `java.util.zip.CRC32`.
/// 编译期生成 256 项查表，热路径每字节一次查表而非逐位 8 轮；校验和逐位等价。
const CRC32_TABLE: [u32; 256] = {
    let mut table = [0u32; 256];
    let mut i = 0;
    while i < 256 {
        let mut c = i as u32;
        let mut bit = 0;
        while bit < 8 {
            c = if c & 1 != 0 { (c >> 1) ^ 0xEDB8_8320 } else { c >> 1 };
            bit += 1;
        }
        table[i] = c;
        i += 1;
    }
    table
};

pub fn crc32(bytes: &[u8]) -> u32 {
    let mut crc = 0xFFFF_FFFFu32;
    for &byte in bytes {
        crc = (crc >> 8) ^ CRC32_TABLE[((crc ^ u32::from(byte)) & 0xFF) as usize];
    }
    !crc
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InteractionContext {
    pub interaction_id: JStr,
    pub actor_raw: i64,
    pub targets: Vec<i64>,
    pub primary_target: Option<i64>,
    /// Insertion order preserved on decode; encode sorts by key and rejects
    /// duplicate keys.
    pub metadata: Vec<(JStr, JStr)>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StoryNode {
    Say {
        id: i32,
        text_key: JStr,
    },
    Choice {
        id: i32,
        prompt_key: JStr,
        option_keys: Vec<JStr>,
        branches: Vec<Vec<StoryNode>>,
    },
}

impl StoryNode {
    pub fn id(&self) -> i32 {
        match self {
            StoryNode::Say { id, .. } | StoryNode::Choice { id, .. } => *id,
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DurableStory {
    pub nodes: Vec<StoryNode>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CursorFrame {
    pub parent_choice_id: i32,
    pub branch_index: i32,
    pub next_index: i32,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Checkpoint {
    pub context: InteractionContext,
    pub data_version: i32,
    pub story: DurableStory,
    pub frames: Vec<CursorFrame>,
    pub selections: BTreeMap<i32, i32>,
}

fn hex_encode(bytes: &[u8]) -> String {
    const DIGITS: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        out.push(DIGITS[(b >> 4) as usize] as char);
        out.push(DIGITS[(b & 0x0F) as usize] as char);
    }
    out
}

fn hex_digit(c: char) -> Option<u8> {
    match c {
        '0'..='9' => Some(c as u8 - b'0'),
        'a'..='f' => Some(c as u8 - b'a' + 10),
        'A'..='F' => Some(c as u8 - b'A' + 10),
        _ => None,
    }
}

/// Encode to the lowercase hex storage string after running the same structural
/// validation as decode, so an accepted value always has a decodable encoding.
pub fn encode_checkpoint_hex(checkpoint: &Checkpoint) -> Result<String, ModCompatError> {
    validate_story(&checkpoint.story)?;
    validate_cursor(checkpoint)?;
    let mut out = Writer::new();
    out.write_bytes(MAGIC);
    out.write_i32(FORMAT_VERSION);
    out.write_i32(checkpoint.data_version);
    write_context(&mut out, &checkpoint.context)?;
    write_story_sequence(&mut out, &checkpoint.story.nodes)?;
    out.write_i32(checkpoint.frames.len() as i32);
    for frame in &checkpoint.frames {
        out.write_i32(frame.parent_choice_id);
        out.write_i32(frame.branch_index);
        out.write_i32(frame.next_index);
    }
    out.write_i32(checkpoint.selections.len() as i32);
    for (node, choice) in &checkpoint.selections {
        out.write_i32(*node);
        out.write_i32(*choice);
    }
    let mut bytes = out.into_bytes();
    let checksum = crc32(&bytes);
    bytes.extend_from_slice(&checksum.to_be_bytes());
    Ok(hex_encode(&bytes))
}

/// Mirrors the `persist` gate (`DurableInteractionRuntime.kt:167-171`).
pub fn check_persist_gate(encoded: &str) -> Result<(), ModCompatError> {
    if encoded.len() > MAX_ENCODED_CHARS {
        return Err(ModCompatError::field(format!(
            "剧情续体超过 {MAX_ENCODED_CHARS} 个十六进制字符"
        )));
    }
    decode_checkpoint_hex(encoded).map(|_| ())
}

/// Mirrors `resume`'s data-version checks (`:88-94`).
pub fn check_resume_versions(
    checkpoint: &Checkpoint,
    stored_version: i32,
    declared_version: Option<i32>,
) -> Result<(), ModCompatError> {
    if checkpoint.data_version != stored_version {
        return Err(ModCompatError::field(format!(
            "剧情续体的数据版本不匹配：saved={}, current={stored_version}",
            checkpoint.data_version
        )));
    }
    if let Some(declared) = declared_version {
        if checkpoint.data_version != declared {
            return Err(ModCompatError::field(format!(
                "剧情续体与当前 Mod 声明的数据版本不匹配：saved={}, declared={declared}",
                checkpoint.data_version
            )));
        }
    }
    Ok(())
}

pub fn decode_checkpoint_hex(encoded: &str) -> Result<Checkpoint, ModCompatError> {
    if encoded.len() > MAX_ENCODED_CHARS || encoded.len() % 2 != 0 {
        return Err(ModCompatError::field("剧情续体长度非法"));
    }
    let chars: Vec<char> = encoded.chars().collect();
    if chars.len() != encoded.len() {
        return Err(ModCompatError::field("剧情续体不是合法十六进制"));
    }
    let mut bytes = Vec::with_capacity(chars.len() / 2);
    for pair in chars.chunks(2) {
        let high = hex_digit(pair[0]);
        let low = hex_digit(pair[1]);
        let (Some(high), Some(low)) = (high, low) else {
            return Err(ModCompatError::field("剧情续体不是合法十六进制"));
        };
        bytes.push((high << 4) | low);
    }
    decode_bytes(&bytes)
}

/// Decode raw checkpoint bytes (payload + trailing CRC32).
pub fn decode_bytes(bytes: &[u8]) -> Result<Checkpoint, ModCompatError> {
    decode_bytes_inner(bytes).map_err(|e| {
        if e.kind == ErrorKind::Truncated {
            ModCompatError::new(ErrorKind::Truncated, "剧情续体损坏或截断")
        } else {
            e
        }
    })
}

fn decode_bytes_inner(bytes: &[u8]) -> Result<Checkpoint, ModCompatError> {
    if bytes.len() < MAGIC.len() + 8 {
        return Err(ModCompatError::field("剧情续体长度非法"));
    }
    let payload_end = bytes.len() - 4;
    let payload = &bytes[..payload_end];
    let checksum = u32::from_be_bytes([
        bytes[payload_end],
        bytes[payload_end + 1],
        bytes[payload_end + 2],
        bytes[payload_end + 3],
    ]);
    if crc32(payload) != checksum {
        return Err(ModCompatError::new(
            ErrorKind::InvalidChecksum,
            "剧情续体校验和不匹配",
        ));
    }
    let mut input = Reader::new(payload);
    let magic = input.read_bytes(MAGIC.len())?;
    if magic != MAGIC {
        return Err(ModCompatError::field("剧情续体魔数不匹配"));
    }
    if input.read_i32()? != FORMAT_VERSION {
        return Err(ModCompatError::new(
            ErrorKind::UnsupportedVersion,
            "剧情续体格式版本不受支持",
        ));
    }
    let data_version = input.read_i32()?;
    if data_version < 0 {
        return Err(ModCompatError::field("剧情数据版本非法"));
    }
    let context = read_context(&mut input)?;

    let mut next_node_id: i32 = 0;
    let mut remaining_nodes = MAX_NODES;
    let nodes = read_nodes(&mut input, 0, &mut next_node_id, &mut remaining_nodes)?;
    let story = DurableStory { nodes };

    let frame_count = input.read_i32()?;
    if !(1..=MAX_FRAMES as i32).contains(&frame_count) {
        return Err(ModCompatError::field("剧情游标深度非法"));
    }
    let mut frames = Vec::with_capacity(frame_count as usize);
    for _ in 0..frame_count {
        let parent_choice_id = input.read_i32()?;
        let branch_index = input.read_i32()?;
        if branch_index < 0 {
            return Err(ModCompatError::field("剧情游标分支非法"));
        }
        let next_index = input.read_i32()?;
        if next_index < 0 {
            return Err(ModCompatError::field("剧情游标非法"));
        }
        frames.push(CursorFrame {
            parent_choice_id,
            branch_index,
            next_index,
        });
    }
    if frames.first().map(|f| f.parent_choice_id) != Some(-1) {
        return Err(ModCompatError::field("剧情根游标非法"));
    }
    let selection_count = input.read_i32()?;
    if !(0..=MAX_NODES as i32).contains(&selection_count) {
        return Err(ModCompatError::field("剧情选择日志非法"));
    }
    let mut selections = BTreeMap::new();
    for _ in 0..selection_count {
        let node = input.read_i32()?;
        let choice = input.read_i32()?;
        if selections.insert(node, choice).is_some() {
            return Err(ModCompatError::field("剧情选择日志节点重复"));
        }
    }
    if input.remaining() != 0 {
        return Err(ModCompatError::field("剧情续体存在多余字节"));
    }
    let checkpoint = Checkpoint {
        context,
        data_version,
        story,
        frames,
        selections,
    };
    validate_story(&checkpoint.story)?;
    validate_cursor(&checkpoint)?;
    Ok(checkpoint)
}

fn read_nodes(
    input: &mut Reader<'_>,
    depth: usize,
    next_node_id: &mut i32,
    remaining_nodes: &mut usize,
) -> Result<Vec<StoryNode>, ModCompatError> {
    if depth > MAX_DEPTH {
        return Err(ModCompatError::field("剧情分支深度非法"));
    }
    let count = input.read_i32()?;
    if count < 0 || count as usize > *remaining_nodes {
        return Err(ModCompatError::field("剧情节点数量非法"));
    }
    let count = count as usize;
    *remaining_nodes -= count;
    let mut nodes = Vec::with_capacity(count);
    for _ in 0..count {
        match input.read_u8()? {
            1 => {
                let id = *next_node_id;
                *next_node_id = next_node_id.wrapping_add(1);
                let text_key = input.read_jstr()?;
                nodes.push(StoryNode::Say { id, text_key });
            }
            2 => {
                let prompt_key = input.read_jstr()?;
                let option_count = input.read_i32()?;
                if !(2..=MAX_CHOICES as i32).contains(&option_count) {
                    return Err(ModCompatError::field("剧情选项非法"));
                }
                let mut option_keys = Vec::with_capacity(option_count as usize);
                for _ in 0..option_count {
                    option_keys.push(input.read_jstr()?);
                }
                let branch_count = input.read_i32()?;
                if branch_count != option_count {
                    return Err(ModCompatError::field("剧情分支数量非法"));
                }
                let id = *next_node_id;
                *next_node_id = next_node_id.wrapping_add(1);
                let mut branches = Vec::with_capacity(branch_count as usize);
                for _ in 0..branch_count {
                    branches.push(read_nodes(
                        input,
                        depth + 1,
                        next_node_id,
                        remaining_nodes,
                    )?);
                }
                nodes.push(StoryNode::Choice {
                    id,
                    prompt_key,
                    option_keys,
                    branches,
                });
            }
            _ => return Err(ModCompatError::field("剧情节点类型非法")),
        }
    }
    Ok(nodes)
}

fn write_context(out: &mut Writer, context: &InteractionContext) -> Result<(), ModCompatError> {
    out.write_jstr(&context.interaction_id)?;
    out.write_i64(context.actor_raw);
    out.write_i32(context.targets.len() as i32);
    for raw in &context.targets {
        out.write_i64(*raw);
    }
    out.write_u8(u8::from(context.primary_target.is_some()));
    if let Some(raw) = context.primary_target {
        out.write_i64(raw);
    }
    let mut metadata: Vec<(&JStr, &JStr)> = context
        .metadata
        .iter()
        .map(|(k, v)| (k, v))
        .collect();
    metadata.sort_by(|a, b| a.0.cmp(b.0));
    for pair in metadata.windows(2) {
        if pair[0].0 == pair[1].0 {
            return Err(ModCompatError::field(format!(
                "剧情元数据键重复: {}",
                pair[0].0
            )));
        }
    }
    out.write_i32(context.metadata.len() as i32);
    for (key, value) in metadata {
        out.write_jstr(key)?;
        out.write_jstr(value)?;
    }
    Ok(())
}

fn read_context(input: &mut Reader<'_>) -> Result<InteractionContext, ModCompatError> {
    let interaction_id = input.read_jstr()?;
    let actor_raw = input.read_i64()?;
    let target_count = input.read_i32()?;
    if !(0..=MAX_TARGETS as i32).contains(&target_count) {
        return Err(ModCompatError::field("剧情参与者数量非法"));
    }
    let mut targets = Vec::with_capacity(target_count as usize);
    for _ in 0..target_count {
        targets.push(input.read_i64()?);
    }
    let primary_target = if input.read_u8()? != 0 {
        Some(input.read_i64()?)
    } else {
        None
    };
    let metadata_count = input.read_i32()?;
    if !(0..=MAX_TARGETS as i32).contains(&metadata_count) {
        return Err(ModCompatError::field("剧情元数据数量非法"));
    }
    let mut metadata = Vec::with_capacity(metadata_count as usize);
    let mut seen: HashSet<JStr> = HashSet::with_capacity(metadata_count as usize * 2);
    for _ in 0..metadata_count {
        let key = input.read_jstr()?;
        let value = input.read_jstr()?;
        if !seen.insert(key.clone()) {
            return Err(ModCompatError::field("剧情元数据键重复"));
        }
        metadata.push((key, value));
    }
    Ok(InteractionContext {
        interaction_id,
        actor_raw,
        targets,
        primary_target,
        metadata,
    })
}

fn write_story_sequence(out: &mut Writer, nodes: &[StoryNode]) -> Result<(), ModCompatError> {
    out.write_i32(nodes.len() as i32);
    for node in nodes {
        match node {
            StoryNode::Say { text_key, .. } => {
                out.write_u8(1);
                out.write_jstr(text_key)?;
            }
            StoryNode::Choice {
                prompt_key,
                option_keys,
                branches,
                ..
            } => {
                out.write_u8(2);
                out.write_jstr(prompt_key)?;
                out.write_i32(option_keys.len() as i32);
                for key in option_keys {
                    out.write_jstr(key)?;
                }
                out.write_i32(branches.len() as i32);
                for branch in branches {
                    write_story_sequence(out, branch)?;
                }
            }
        }
    }
    Ok(())
}

fn index_nodes(nodes: &[StoryNode]) -> BTreeMap<i32, &StoryNode> {
    fn visit<'a>(
        sequence: &'a [StoryNode],
        indexed: &mut BTreeMap<i32, &'a StoryNode>,
    ) {
        for node in sequence {
            indexed.insert(node.id(), node);
            if let StoryNode::Choice { branches, .. } = node {
                for branch in branches {
                    visit(branch, indexed);
                }
            }
        }
    }
    let mut indexed = BTreeMap::new();
    visit(nodes, &mut indexed);
    indexed
}

fn require_story_key(key: &JStr) -> Result<(), ModCompatError> {
    let units = key.units();
    if units.is_empty() || units.len() > MAX_KEY_LENGTH {
        return Err(ModCompatError::field("剧情文案键长度非法"));
    }
    if !units
        .iter()
        .all(|&u| matches!(u, 0x61..=0x7A | 0x30..=0x39 | 0x5F | 0x2E | 0x2D))
    {
        return Err(ModCompatError::field("剧情文案键只许小写字母/数字/_/./-"));
    }
    Ok(())
}

pub fn validate_story(story: &DurableStory) -> Result<(), ModCompatError> {
    fn visit(nodes: &[StoryNode], depth: usize, count: &mut i32) -> Result<(), ModCompatError> {
        if depth > MAX_DEPTH {
            return Err(ModCompatError::field(format!(
                "剧情分支深度超过 {MAX_DEPTH}"
            )));
        }
        for node in nodes {
            if node.id() != *count {
                return Err(ModCompatError::field(format!(
                    "剧情节点 id 不连续：{} != {count}",
                    node.id()
                )));
            }
            *count += 1;
            if *count > MAX_NODES as i32 {
                return Err(ModCompatError::field(format!(
                    "剧情节点超过 {MAX_NODES}"
                )));
            }
            match node {
                StoryNode::Say { text_key, .. } => require_story_key(text_key)?,
                StoryNode::Choice {
                    prompt_key,
                    option_keys,
                    branches,
                    ..
                } => {
                    require_story_key(prompt_key)?;
                    if !(2..=MAX_CHOICES).contains(&option_keys.len()) {
                        return Err(ModCompatError::field("剧情选项数量非法"));
                    }
                    let distinct: HashSet<&JStr> = option_keys.iter().collect();
                    if distinct.len() != option_keys.len() {
                        return Err(ModCompatError::field("剧情选项文案键重复"));
                    }
                    for key in option_keys {
                        require_story_key(key)?;
                    }
                    if branches.len() != option_keys.len() {
                        return Err(ModCompatError::field("剧情分支数量非法"));
                    }
                    for branch in branches {
                        visit(branch, depth + 1, count)?;
                    }
                }
            }
        }
        Ok(())
    }
    let mut count = 0;
    visit(&story.nodes, 0, &mut count)
}

fn sequence_for<'a>(
    story: &'a DurableStory,
    frame: &CursorFrame,
    indexed: &BTreeMap<i32, &'a StoryNode>,
) -> Result<&'a [StoryNode], ModCompatError> {
    if frame.parent_choice_id < 0 {
        return Ok(&story.nodes);
    }
    let Some(StoryNode::Choice { branches, .. }) = indexed.get(&frame.parent_choice_id) else {
        return Err(ModCompatError::field(format!(
            "剧情恢复游标指向不存在的选择节点：{}",
            frame.parent_choice_id
        )));
    };
    if frame.branch_index < 0 {
        return Err(ModCompatError::field(format!(
            "剧情恢复游标指向不存在的分支：{}/{}",
            frame.parent_choice_id, frame.branch_index
        )));
    }
    branches
        .get(frame.branch_index as usize)
        .map(|v| v.as_slice())
        .ok_or_else(|| {
            ModCompatError::field(format!(
                "剧情恢复游标指向不存在的分支：{}/{}",
                frame.parent_choice_id, frame.branch_index
            ))
        })
}

pub fn validate_cursor(checkpoint: &Checkpoint) -> Result<(), ModCompatError> {
    let indexed = index_nodes(&checkpoint.story.nodes);
    let frames = &checkpoint.frames;
    let selections = &checkpoint.selections;
    let mut expected: HashSet<i32> = HashSet::new();
    let first = frames
        .first()
        .ok_or_else(|| ModCompatError::field("剧情根游标非法"))?;
    if first.parent_choice_id != -1 || first.branch_index != 0 {
        return Err(ModCompatError::field("剧情根游标非法"));
    }
    for (index, frame) in frames.iter().enumerate() {
        let sequence = sequence_for(&checkpoint.story, frame, &indexed)?;
        if frame.next_index < 0 || frame.next_index as usize > sequence.len() {
            return Err(ModCompatError::field("剧情恢复游标越界"));
        }
        for node in &sequence[..frame.next_index as usize] {
            if matches!(node, StoryNode::Choice { .. }) {
                expected.insert(node.id());
            }
        }
        if index == 0 {
            continue;
        }
        let parent = &frames[index - 1];
        let parent_sequence = sequence_for(&checkpoint.story, parent, &indexed)?;
        let choice_index = parent.next_index - 1;
        let choice = if choice_index >= 0 {
            parent_sequence.get(choice_index as usize)
        } else {
            None
        };
        let Some(StoryNode::Choice {
            id: choice_id,
            branches,
            ..
        }) = choice
        else {
            return Err(ModCompatError::field(format!(
                "剧情恢复游标父帧未停在已选择节点：{}",
                frame.parent_choice_id
            )));
        };
        if *choice_id != frame.parent_choice_id {
            return Err(ModCompatError::field("剧情恢复游标不是当前父选择的分支"));
        }
        if selections.get(&frame.parent_choice_id) != Some(&frame.branch_index) {
            return Err(ModCompatError::field("剧情恢复分支与选择日志不一致"));
        }
        if frame.branch_index < 0 || frame.branch_index as usize >= branches.len() {
            return Err(ModCompatError::field("剧情恢复游标指向不存在的分支"));
        }
    }
    let selection_keys: HashSet<i32> = selections.keys().copied().collect();
    if selection_keys != expected {
        return Err(ModCompatError::field(
            "剧情选择日志与已到达路径不一致",
        ));
    }
    for (node_id, branch_index) in selections {
        let Some(StoryNode::Choice { branches, .. }) = indexed.get(node_id) else {
            return Err(ModCompatError::field(
                "剧情选择日志指向不存在的选择节点",
            ));
        };
        if *branch_index < 0 || *branch_index as usize >= branches.len() {
            return Err(ModCompatError::field(format!(
                "存档中的剧情选择越界：node={node_id}"
            )));
        }
    }
    Ok(())
}

/// Decode, remap every entity id and re-encode (`remapDurableCheckpoint`,
/// `DurableInteractionRuntime.kt:189-201`).
pub fn remap_checkpoint(
    encoded: &str,
    mut remap: impl FnMut(i64) -> i64,
) -> Result<String, ModCompatError> {
    let mut checkpoint = decode_checkpoint_hex(encoded)?;
    checkpoint.context.actor_raw = remap(checkpoint.context.actor_raw);
    checkpoint.context.targets = checkpoint
        .context
        .targets
        .into_iter()
        .map(&mut remap)
        .collect();
    checkpoint.context.primary_target =
        checkpoint.context.primary_target.map(&mut remap);
    encode_checkpoint_hex(&checkpoint)
}
