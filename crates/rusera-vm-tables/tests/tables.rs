use rusera_vm_tables::*;

fn folded_eq(got: FoldResult, expected: &str) -> bool {
    match got {
        FoldResult::Folded(s) => s == expected,
        FoldResult::Null => expected.is_empty(),
        FoldResult::Throw(s) => s == expected,
    }
}

#[test]
fn counts_lock_the_live_registry_baseline() {
    // 250 = 29 internal + 42 stack + 10 extension + 169 statement opcodes.
    assert_eq!(OPCODE_COUNT, 250);
    assert_eq!(INTERNAL_COUNT, 29);
    assert_eq!(MAX_STATEMENT_OPCODE, 197);
    assert_eq!(STATEMENT_ALIAS_COUNT, 315);
    assert_eq!(OPCODE_KIND_RANGE_COUNT, 9);
    assert_eq!(FUNCTION_CODE_COUNT, 317);
    assert_eq!(FUNC_BY_NAME_COUNT, 315);
    assert_eq!(METHOD_NAME_COUNT, 340);
    assert_eq!(BUILTIN_VAR_COUNT, 161);
    assert_eq!(BUILTIN_FUNC_COUNT, 340);
    assert_eq!(BUILTIN_COUNT, 340);
    assert_eq!(FOLD_PROBE_COUNT, 20);
    assert_eq!(ISA_INSTRUCTION_COUNT, 177);
    assert_eq!(ERROR_TEXT_COUNT, 104);
    assert_eq!(VARIABLE_CODE_CONSTANT_COUNT, 195);
    assert_eq!(ArgType::COUNT, 73);
    assert_eq!(OperatorCode::COUNT, 30);
    assert_eq!(OperandType::ALL.len(), 3);
    assert_eq!(OpcodeClass::from_name("unknown"), Some(OpcodeClass::Unknown));
}

#[test]
fn opcode_tables_are_dense_and_classified() {
    for (i, row) in OPCODES.iter().enumerate() {
        assert_eq!(row.id as usize, i);
        assert_eq!(OpcodeClass::from_name(row.class.name()), Some(row.class));
    }
    assert_eq!(opcode(0).unwrap().name, "_NOP");
    assert_eq!(opcode(0).unwrap().class, OpcodeClass::Internal);
    assert_eq!(opcode(28).unwrap().name, "_EVAL_STR");
    assert_eq!(opcode(29).unwrap().name, "BEGIN");
    assert_eq!(opcode(29).unwrap().class, OpcodeClass::Flow);
    assert_eq!(opcode(197).unwrap().name, "UPDATECHECK");
    assert_eq!(opcode(197).unwrap().class, OpcodeClass::Other);
    assert_eq!(opcode(198).unwrap().class, OpcodeClass::Extension);
    assert_eq!(opcode(249).unwrap().name, "_EVAL_FLOAT");
    assert_eq!(opcode(250), None);
    assert_eq!(opcode_class(249), Some(OpcodeClass::Extension));
    assert!(!OpcodeClass::Extension.is_statement_class());
    assert!(OpcodeClass::Flow.is_statement_class());
}

#[test]
fn kind_ranges_cover_statement_opcodes_contiguously() {
    assert_eq!(OPCODE_KIND_RANGES[0].lo, INTERNAL_COUNT);
    for pair in OPCODE_KIND_RANGES.windows(2) {
        assert_eq!(pair[1].lo, pair[0].hi + 1);
    }
    assert_eq!(OPCODE_KIND_RANGES.last().unwrap().hi, MAX_STATEMENT_OPCODE);
    assert_eq!(opcode_kind(28), None);
    assert_eq!(opcode_kind(29), Some(OpcodeClass::Flow));
    assert_eq!(opcode_kind(197), Some(OpcodeClass::Other));
    assert_eq!(opcode_kind(198), None);
    // Every statement-class opcode lies in exactly one range of its own class.
    for row in OPCODES.iter().skip(INTERNAL_COUNT as usize).take(169) {
        let kind = opcode_kind(row.id).expect("statement opcode must have a kind");
        assert_eq!(kind, row.class);
        assert!(kind.is_statement_class());
    }
}

#[test]
fn statement_aliases_resolve_to_numbered_opcodes() {
    assert_eq!(STATEMENT_ALIASES.len(), 315);
    for alias in STATEMENT_ALIASES.iter() {
        assert!(alias.opcode < OPCODE_COUNT as u16, "alias points outside opcode table: {alias:?}");
        assert!(
            opcode_by_name(alias.canonical).is_some(),
            "alias canonical is not a numbered opcode: {alias:?}"
        );
    }
    let print = statement_alias("PRINT").unwrap();
    assert_eq!(print.opcode, 70);
    assert_eq!(print.variant, 0);
    assert_eq!(print.canonical, "PRINT");
    let pf = statement_alias("PRINTFORM").unwrap();
    assert_eq!(pf.opcode, 70);
    assert_eq!(pf.variant, 9);
    assert_eq!(pf.canonical, "PRINT");
    assert_eq!(statement_alias("printform_does_not_exist"), None);
    // PRINTFORM is an alias, not a numbered opcode name; its target is opcode 70 "PRINT".
    assert_eq!(opcode_by_name("PRINT"), Some(70));
    assert_eq!(opcode_by_name_ci("print"), Some(70));
    assert_eq!(opcode_by_name("PRINTFORM"), None);
    assert_eq!(statement_alias_ci("printform").map(|a| a.variant), Some(9));
}

#[test]
fn alias_collision_rule_is_deterministic_and_keeps_every_name() {
    // Six raw (opcode, variant) collisions existed. Canonical/name priority keeps one
    // row in place and moves only the displaced aliases above the opcode's raw maximum.
    let expected_moved = [
        ("ENDDATA", 3),
        ("TEXT_BGC_OFF", 1),
        ("TONEINPUT", 2),
        ("TONEINPUTS", 2),
        ("TRYCALLSTR", 12),
        ("TRYJUMP", 13),
    ];
    for (name, variant) in expected_moved {
        assert_eq!(
            statement_alias(name).unwrap().variant,
            variant,
            "deterministic displaced variant for {name}"
        );
    }
    for (name, variant) in [
        ("CALL", 1),
        ("TRYCCALLSTR", 2),
        ("RESETBGCOLOR", 0),
        ("TINPUTNF", 1),
        ("TINPUTSNF", 1),
        ("DISABLE_INPUT_MACRO", 0),
    ] {
        assert_eq!(
            statement_alias(name).unwrap().variant,
            variant,
            "collision winner for {name}"
        );
    }
    let mut slots = std::collections::BTreeSet::new();
    for row in STATEMENT_ALIASES.iter() {
        assert!(slots.insert((row.opcode, row.variant)), "duplicate slot: {row:?}");
        assert_eq!(row.canonical, opcode(row.opcode).unwrap().name);
    }
}

#[test]
fn funcodes_enum_and_rows_agree() {
    assert_eq!(FunctionCode::__NULL__.ordinal(), 0);
    assert_eq!(FunctionCode::__NULL__.row().name, "__NULL__");
    assert_eq!(FunctionCode::__NULL__.row().kind, StmtKind::Other);
    assert_eq!(FunctionCode::SET.ordinal(), 1);
    let set = FunctionCode::SET.row();
    assert_eq!(set.name, "SET");
    assert_eq!(set.arg_type, ArgType::SP_SET);
    assert_eq!(set.flag, 4);
    assert_eq!(set.kind, StmtKind::Variable);
    assert_eq!(FunctionCode::from_name("SET"), Some(FunctionCode::SET));
    assert_eq!(FunctionCode::from_name("NOPE"), None);
    assert_eq!(FunctionCode::ALL.len(), FUNCTION_CODES.len());
    for (i, row) in FUNCTION_CODES.iter().enumerate() {
        assert_eq!(row.code.ordinal() as usize, i);
        assert_eq!(row.code.name(), row.name);
        assert_eq!(FunctionCode::from_name(row.name), Some(row.code));
        assert_eq!(StmtKind::from_name(row.kind.name()), Some(row.kind));
        assert_eq!(ArgType::from_name(row.arg_type.name()), Some(row.arg_type));
    }
    assert_eq!(FUNCTION_CODES[FunctionCode::SET as usize].name, "SET");
}

#[test]
fn func_byname_vars_and_funcs_resolve() {
    assert_eq!(func_by_key("PRINTFORM"), Some(FunctionCode::PRINTFORM));
    assert_eq!(func_by_key("PRINT"), Some(FunctionCode::PRINT));
    assert_eq!(func_by_key("NO_SUCH_KEY"), None);
    for b in FUNC_BY_NAME.iter() {
        assert_eq!(b.code.name(), b.key, "byname key must equal its code name");
    }
    let a = BUILTIN_VARS.iter().find(|v| v.key == "A").unwrap();
    // `var A A INT 1 0 0` — dimension byte 1, not character data, not const.
    assert_eq!(a.name, "A");
    assert_eq!(a.ty, OperandType::Int);
    assert_eq!(a.dimension, 1);
    assert!(!a.is_character_data);
    assert!(!a.is_const);
    let abl = BUILTIN_VARS.iter().find(|v| v.key == "ABL").unwrap();
    assert!(abl.is_character_data);
    assert!(!abl.is_const);
    let ablname = BUILTIN_VARS.iter().find(|v| v.key == "ABLNAME").unwrap();
    assert!(!ablname.is_character_data);
    assert!(ablname.is_const);
    let func_abs = BUILTIN_FUNCS.iter().find(|f| f.key == "ABS").unwrap();
    assert_eq!(func_abs.ty, OperandType::Int);
    assert!(!func_abs.can_return_float);
}

#[test]
fn builtins_cover_runtime_and_flags() {
    let abs = builtin_by_name_ci("abs").expect("ABS builtin");
    assert_eq!(abs.name, "ABS");
    assert_eq!(abs.ret_type, OperandType::Int);
    assert_eq!((abs.min_args, abs.max_args, abs.omit_start), (1, 1, -1));
    assert!(abs.variadic.is_none());
    assert!(!abs.placeholder);
    assert!(!abs.needs_expr_args);

    let ms = builtin_by_name_ci("ARRAYMSORT").unwrap();
    assert!(ms.needs_expr_args);
    assert_eq!((ms.min_args, ms.max_args), (1, -1));

    let dt = builtin_by_name("DT_ROW_ADD").unwrap();
    let v = dt.variadic.expect("DT_ROW_ADD is variadic");
    assert_eq!((v.fixed_prefix, v.group_size, v.exact_form_args, v.min_group_args), (1, 2, 4, 1));
    assert!(dt.needs_expr_args);

    assert_eq!(builtin_id_ci("abs").unwrap().method_name(), Some("ABS"));
    assert_eq!(builtin_id_ci("abs").unwrap().row().map(|r| r.name), Some("ABS"));
    assert_eq!(builtin_id_ci("no_such_builtin"), None);
    assert_eq!(builtin_by_name_ci("no_such_builtin"), None);

    for (i, b) in BUILTINS.iter().enumerate() {
        assert!(!b.placeholder, "placeholder bit must stay 0 in the fixture: {}", b.name);
        assert_eq!(METHOD_NAMES[i], b.name, "method list and builtins are parallel");
        let id = builtin_id_ci(b.name).unwrap();
        assert_eq!(id.0 as usize, i);
        if let Some(v) = b.variadic {
            assert!(v.group_size > 0);
        }
    }
}

#[test]
fn fold_oracle_probes_match() {
    let p = fold_probe("POWER", FoldEntry::Int, "2,10").unwrap();
    assert!(folded_eq(p.result, "1024"));
    let p = fold_probe("POWER", FoldEntry::Int, "10,-1").unwrap();
    assert!(folded_eq(p.result, "0"));
    let p = fold_probe("COLOR_FROMNAME", FoldEntry::Int, "\"red\"").unwrap();
    assert!(folded_eq(p.result, "16711680"));
    let p = fold_probe("COLOR_FROMNAME", FoldEntry::Int, "\"transparent\"").unwrap();
    assert_eq!(p.result, FoldResult::Throw("CodeEE"));
    let p = fold_probe("VARSIZE", FoldEntry::Int, "FLAG,0").unwrap();
    assert_eq!(p.result, FoldResult::Null);
    let p = fold_probe("UNICODE", FoldEntry::Str, "65").unwrap();
    assert!(folded_eq(p.result, "A"));
    let p = fold_probe("UNICODE", FoldEntry::Str, "1114112").unwrap();
    assert_eq!(p.result, FoldResult::Throw("CodeEE"));
    assert!(fold_probe("POWER", FoldEntry::Str, "2,10").is_none());
}

#[test]
fn error_texts_carry_three_languages_and_anchors() {
    let m = error_text("MacroOverLimit").unwrap();
    assert_eq!(m.lang_cs, 3554);
    assert_eq!(m.zhs_xml, 843);
    assert_eq!(m.eng_xml, 846);
    assert_eq!(m.zhs_root_xml, None);
    assert_eq!(m.args, 1);
    assert_eq!(m.status, "registered");
    assert!(m.ja.contains("{0}"));
    assert!(m.zhs.contains("{0}"));
    assert!(m.en.contains("{0}"));

    let d = error_text("DivideByZero").unwrap();
    assert_eq!(d.zhs_root_xml, Some(236));
    assert_eq!(d.args, 0);
    assert_eq!(d.ja, "0による除算が行なわれました");
    assert_eq!(d.zhs, "除数为0的除法运算");
    assert_eq!(d.en, "A division by zero has been attempted");
    assert_eq!(error_text_ci("dividebyzero").map(|e| e.id), Some("DivideByZero"));
    assert_eq!(error_text("Nope"), None);
    for e in ERROR_TEXTS.iter() {
        assert!(e.zhs_xml > 0 && e.eng_xml > 0 && e.lang_cs > 0);
        assert!(!e.used_at.is_empty());
    }
}

#[test]
fn error_text_used_at_is_pure_documentation() {
    const LEDGER_TERMS: &[&str] = &[
        "组长",
        "接线",
        "lane",
        "B10",
        "B13",
        "本路",
        "产品侧",
        "退役",
        "旧树",
        "台账",
        "drift",
        "裁定",
        "真确侧",
        "自造串",
        "可锚",
        "同形",
        "钉",
    ];
    for row in ERROR_TEXTS.iter() {
        for term in LEDGER_TERMS {
            assert!(
                !row.used_at.contains(term),
                "error text {} leaks development ledger term {term:?}: {}",
                row.id,
                row.used_at
            );
        }
    }
}

#[test]
fn isa_compatibility_view_tracks_live_registry() {
    let vari = isa_instruction("VARI").unwrap();
    assert_eq!(vari.kind, "variable");
    assert_eq!(vari.arg_form, "INT_ASIGN");
    assert_eq!(vari.aliases_raw, "VARI");
    assert_eq!(vari.flag, Some(0));
    assert_eq!(vari.source, "FunctionIdentifier.cs:33-51");
    let print = isa_instruction("PRINT").unwrap();
    assert_eq!(print.kind, "display");
    assert_eq!(print.arg_form, "PRINT");
    assert_eq!(print.flag, None, "PRINT live family flags vary by alias");
    assert!(print.aliases_raw.starts_with("PRINT, PRINTL, PRINTW, PRINTV,"));
    assert!(print.aliases_raw.contains("PRINTFORMSN"));
    assert_eq!(isa_instruction_ci("print").map(|i| i.name), Some("PRINT"));
    assert_eq!(isa_instruction("NOPE"), None);

    // The four contradictions called out by review now come from the live registry.
    for name in ["HTML_PRINTC", "TEXT_BGC_ON", "TWAIT", "TOOLTIP_SETCOLOR", "PLAYSOUND"] {
        let isa = isa_instruction(name).unwrap();
        let live = function_code_by_name(name).unwrap().row();
        assert_eq!(
            isa.arg_form,
            live.arg_type.name(),
            "{name} arg_form must match live ArgType"
        );
        assert_eq!(isa.kind, live.kind.name().to_ascii_lowercase());
    }
    assert_eq!(isa_instruction("HTML_PRINTC").unwrap().arg_form, "SP_HTML_PRINT");
    assert_eq!(isa_instruction("TEXT_BGC_ON").unwrap().arg_form, "SP_SWAP");

    // Every ISA row is a projection of live FunctionCodes named in aliases_raw.
    for isa in ISA_INSTRUCTIONS.iter() {
        let mut args = std::collections::BTreeSet::new();
        let mut kinds = std::collections::BTreeSet::new();
        let mut flags = std::collections::BTreeSet::new();
        for token in isa.aliases_raw.split(", ") {
            let fc = function_code_by_name(token)
                .unwrap_or_else(|| panic!("ISA {} carries non-live name {token}", isa.name));
            let row = fc.row();
            assert_eq!(row.name, token);
            args.insert(row.arg_type.name().to_string());
            kinds.insert(row.kind.name().to_ascii_lowercase());
            flags.insert(row.flag as i64);
            assert!(
                ArgType::from_name(row.arg_type.name()).is_some(),
                "live arg type must be a generated ArgType"
            );
        }
        assert_eq!(
            isa.arg_form,
            args.into_iter().collect::<Vec<_>>().join(" / "),
            "ISA {} arg_form projection",
            isa.name
        );
        assert_eq!(
            isa.kind,
            kinds.into_iter().collect::<Vec<_>>().join(" / "),
            "ISA {} kind projection",
            isa.name
        );
        assert_eq!(
            isa.flag,
            if flags.len() == 1 {
                flags.into_iter().next()
            } else {
                None
            },
            "ISA {} flag projection",
            isa.name
        );
    }
}

#[test]
fn single_source_projections_match_public_views() {
    for (i, builtin) in BUILTINS.iter().enumerate() {
        assert_eq!(METHOD_NAMES[i], builtin.name, "method name {i}");
        let func = &BUILTIN_FUNCS[i];
        assert_eq!(func.key, builtin.name, "builtin func key {i}");
        assert_eq!(func.ty, builtin.ret_type, "builtin func type {i}");
        assert_eq!(
            BuiltinId(i as u16).method_name(),
            Some(builtin.name),
            "BuiltinId::method_name delegates to BUILTINS"
        );
    }
    // can_return_float is live metadata independent of ret_type.
    assert!(builtin_by_name("POWER").unwrap().ret_type == OperandType::Int);
    let power = BUILTIN_FUNCS
        .iter()
        .find(|f| f.key == "POWER")
        .unwrap();
    assert!(power.can_return_float);
    let tofloat = BUILTIN_FUNCS
        .iter()
        .find(|f| f.key == "TOFLOAT")
        .unwrap();
    assert_eq!(tofloat.ty, OperandType::Float);
    assert!(!tofloat.can_return_float);

    for (i, row) in FUNCTION_CODES.iter().enumerate() {
        assert_eq!(FunctionCode::from_ordinal(i as u16), Some(row.code));
        assert_eq!(row.code.ordinal() as usize, i);
        assert_eq!(row.name, row.code.name());
    }
    assert_eq!(FunctionCode::from_ordinal(FUNCTION_CODE_COUNT as u16), None);
    assert_eq!(
        FunctionCode::ALL.as_slice(),
        FUNCTION_CODES.map(|r| r.code).as_slice()
    );
    for row in FUNC_BY_NAME.iter() {
        assert_eq!(row.key, row.code.name());
    }
    for row in BUILTIN_VARS.iter() {
        assert_eq!(row.key, row.name);
    }
}

#[test]
fn sorted_indexes_match_linear_oracle() {
    // Opcode name lookup (exact + ASCII case-insensitive).
    let linear_opcode = |pred: &dyn Fn(&str) -> bool| OPCODES.iter().find(|o| pred(o.name)).map(|o| o.id);
    for row in OPCODES.iter() {
        assert_eq!(opcode_by_name(row.name), Some(row.id));
        assert_eq!(opcode_by_name_ci(&row.name.to_ascii_lowercase()), Some(row.id));
        assert_eq!(opcode_by_name(row.name), linear_opcode(&|n| n == row.name));
    }
    assert_eq!(opcode_by_name("__missing__"), None);
    assert_eq!(opcode_by_name_ci("__missing__"), None);

    // Kind ranges across and beyond the full u16 table.
    for id in 0..=300u16 {
        let got = opcode_kind(id);
        let linear = OPCODE_KIND_RANGES
            .iter()
            .find(|r| r.lo <= id && id <= r.hi)
            .map(|r| r.kind);
        assert_eq!(got, linear, "opcode_kind({id})");
    }

    // Function code names and ordinals.
    for row in FUNCTION_CODES.iter() {
        assert_eq!(function_code_by_name(row.name), Some(row.code));
        assert_eq!(row.code.name(), row.name);
    }
    assert_eq!(function_code_by_name("__missing__"), None);

    // Every fold probe resolves to its row (None when entry/name/args differ).
    for row in FOLD_PROBES.iter() {
        let got = fold_probe(row.fn_name, row.entry, row.args).unwrap();
        assert_eq!(got, row);
    }
    assert_eq!(fold_probe("POWER", FoldEntry::Str, "2,10"), None);
    assert_eq!(fold_probe("POWER", FoldEntry::Int, "no-such-args"), None);

    // Error text id indexes (exact + case-insensitive).
    for row in ERROR_TEXTS.iter() {
        assert_eq!(error_text(row.id).unwrap(), row);
        assert_eq!(error_text_ci(&row.id.to_ascii_lowercase()).unwrap(), row);
    }
    assert_eq!(error_text("__missing__"), None);
    assert_eq!(error_text_ci("__missing__"), None);

    // ISA compatibility view indexes.
    for row in ISA_INSTRUCTIONS.iter() {
        assert_eq!(isa_instruction(row.name).unwrap(), row);
        assert_eq!(isa_instruction_ci(&row.name.to_ascii_lowercase()).unwrap(), row);
    }
    assert_eq!(isa_instruction("__missing__"), None);
    assert_eq!(isa_instruction_ci("__missing__"), None);

    // Variable code constant lookup.
    for (name, value) in VARIABLE_CODE_CONSTANTS.iter() {
        assert_eq!(variable_code(name), Some(*value));
    }
    assert_eq!(variable_code("__missing__"), None);
}

#[test]
fn operator_and_variable_codes_match_kotlin() {
    let plus = OperatorCode::from_name("PLUS").unwrap();
    assert_eq!(plus.value(), 0x30180);
    assert!(plus.is_unary());
    assert!(plus.is_binary());
    assert!(!plus.is_ternary());
    assert!(!plus.is_unary_after());
    assert_eq!(plus.priority(), 0x80);
    assert_eq!(OperatorCode::from_value(0x30180), Some(plus));

    let inc = OperatorCode::INCREMENT;
    assert_eq!(inc.value(), 0x92000);
    assert!(inc.is_unary());
    assert!(inc.is_unary_after());
    assert!(!inc.is_binary());

    let not = OperatorCode::NOT;
    assert!(not.is_unary());
    assert!(!not.is_unary_after());

    let tern = OperatorCode::TERNARY_A;
    assert!(tern.is_ternary());
    assert_eq!(tern.priority(), 0x05);

    let assign = OperatorCode::ASSIGNMENT;
    assert_eq!(assign.value(), 0x1FE);
    assert_eq!(assign.priority(), 0xFE);
    assert!(!assign.is_binary());
    assert_eq!(OperatorCode::NULL.value(), 0);
    assert_eq!(OperatorCode::from_value(0x123456), None);
    assert_eq!(OperatorCode::from_name("nope"), None);

    assert_eq!(NULL, 0);
    assert_eq!(CAN_FORBID, 65536);
    assert_eq!(INTEGER, 131072);
    assert_eq!(STRING, 262144);
    assert_eq!(ARRAY_1D, 524288);
    assert_eq!(CHARACTER_DATA, 1048576);
    assert_eq!(GLOBAL, 67108864);
    assert_eq!(variable_code("INTEGER"), Some(131072));
    assert_eq!(variable_code("NO_SUCH"), None);
}

#[test]
fn enums_round_trip_and_sizes_are_fixed() {
    assert_eq!(std::mem::size_of::<OperandType>(), 1);
    assert_eq!(std::mem::size_of::<ArgType>(), 2);
    assert_eq!(std::mem::size_of::<StmtKind>(), 1);
    assert_eq!(std::mem::size_of::<OpcodeClass>(), 1);
    assert_eq!(std::mem::size_of::<FunctionCode>(), 2);
    assert_eq!(std::mem::size_of::<OperatorCode>(), 4);

    for t in OperandType::ALL {
        assert_eq!(OperandType::from_name(t.name()), Some(t));
    }
    for a in ArgType::ALL {
        assert_eq!(ArgType::from_name(a.name()), Some(a));
    }
    assert_eq!(ArgType::from_name("PRINT"), Some(ArgType::PRINT));
    assert_eq!(ArgType::__NULL__.name(), "__NULL__");
    for k in [
        StmtKind::Variable,
        StmtKind::Display,
        StmtKind::Flow,
        StmtKind::Input,
        StmtKind::Io,
        StmtKind::Call,
        StmtKind::Data,
        StmtKind::Debug,
        StmtKind::Other,
    ] {
        assert_eq!(StmtKind::from_name(k.name()), Some(k));
    }
    for op in OperatorCode::ALL {
        assert_eq!(OperatorCode::from_value(op.value()), Some(op));
        assert_eq!(OperatorCode::from_name(op.name()), Some(op));
    }
}
