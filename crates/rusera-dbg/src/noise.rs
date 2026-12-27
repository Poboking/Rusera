//! 已知噪声判定（与 Kotlin `NoisePolicy.kt` 同四条模式、同 `cls == "CodeEE"` 前提）。
//! 模式匹配对象是 sweep 记录的**原始** msg。

use std::sync::OnceLock;

use regex::Regex;

fn patterns() -> &'static [Regex] {
    static P: OnceLock<Vec<Regex>> = OnceLock::new();
    P.get_or_init(|| {
        vec![
            Regex::new("数组变量\"[^\"]+\"的第[0-9]+参数\\([0-9]+\\)超出数组范围").expect("noise re 1"),
            Regex::new("角色数组变量\"[^\"]+\"的第[0-9]+个变量\\([0-9]+\\)超出角色登记编号的最大范围")
                .expect("noise re 2"),
            Regex::new("引用类型变量\"[^\"]+\"缺少引用对象").expect("noise re 3"),
            Regex::new("对标记为#FUCNTION\\(S\\)的函数\"@[^\"]+\"\\([^)]*第[0-9]+行\\)进行CALL调用")
                .expect("noise re 4"),
        ]
    })
}

/// 该失败记录是否命中已知噪声模式。
pub fn is_known_noise(cls: &str, msg: &str) -> bool {
    cls == "CodeEE" && patterns().iter().any(|re| re.is_match(msg))
}
