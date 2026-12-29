//! Only short numeric service codes and locally defined hints may outlive
//! a rejected response. Never print the server's text, even on parse errors.
use std::fmt;

use serde::Deserialize;
use serde_json::value::RawValue;
use zeroize::Zeroizing;

#[derive(Default)]
pub(super) struct Rejection {
    status: Option<i32>,
    error: Option<i32>,
    hint: Option<&'static str>,
}

#[derive(Deserialize)]
struct Fields<'a> {
    #[serde(borrow, rename = "STATUS")]
    status: Option<&'a RawValue>,
    #[serde(borrow, rename = "ERRCODE")]
    error: Option<&'a RawValue>,
    #[serde(borrow, rename = "ERRMSG")]
    description: Option<&'a RawValue>,
    #[serde(borrow)]
    message: Option<&'a RawValue>,
    #[serde(borrow)]
    msg: Option<&'a RawValue>,
    #[serde(borrow)]
    result: Option<&'a RawValue>,
}

fn code(value: Option<&RawValue>) -> Option<i32> {
    let raw = value?.get();
    let text = raw
        .strip_prefix('"')
        .and_then(|s| s.strip_suffix('"'))
        .unwrap_or(raw);
    let digits = text.strip_prefix('-').unwrap_or(text);
    if (1..=5).contains(&digits.len()) && digits.bytes().all(|b| b.is_ascii_digit()) {
        text.parse().ok()
    } else {
        None
    }
}

fn hint(value: &RawValue) -> Option<&'static str> {
    let raw = value.get();
    if !raw.starts_with('"') || raw.len() > 1024 {
        return None;
    }
    // Also handle \uXXXX in Chinese messages. Never use free-form text as
    // evidence of successful authentication or as a reason to retry.
    let text = Zeroizing::new(serde_json::from_str::<String>(raw).ok()?);
    let mentions = |terms: &[&str]| terms.iter().any(|term| text.contains(term));
    if mentions(&[
        "账号已锁定",
        "账户已锁定",
        "帐号已锁定",
        "账号被锁",
        "账户被锁",
    ]) {
        Some("服务提示账号锁定")
    } else if mentions(&[
        "过于频繁",
        "过于频密",
        "操作频繁",
        "登录频繁",
        "请求频繁",
        "次数过多",
        "稍后再登录",
        "too many requests",
    ]) {
        Some("服务提示限制登录次数或频率")
    } else if mentions(&["验证码", "二次验证", "人机验证", "安全验证"]) {
        Some("服务提示需要额外验证")
    } else if mentions(&["在其他设备", "已在别处", "重复登录", "已在其他终端"]) {
        Some("服务提示重复登录或其他设备在线")
    } else if mentions(&[
        "密码错误",
        "密码不正确",
        "密码有误",
        "密码不匹配",
        "用户不存在",
        "账号不存在",
        "学号不存在",
        "用户名或密码",
        "账号或密码",
        "帐号或密码",
    ]) {
        Some("服务提示核对学号和密码")
    } else if mentions(&[
        "登录已过期",
        "登录失效",
        "会话失效",
        "会话过期",
        "请重新登录",
    ]) {
        Some("服务提示登录状态失效")
    } else if mentions(&["系统维护", "系统繁忙", "服务繁忙", "服务不可用"]) {
        Some("服务提示维护或繁忙")
    } else {
        None
    }
}

impl Fields<'_> {
    fn hint(&self) -> Option<&'static str> {
        [self.description, self.message, self.msg, self.result]
            .into_iter()
            .flatten()
            .find_map(hint)
    }
}

impl Rejection {
    pub(super) fn read(body: &[u8]) -> Self {
        let Ok(fields) = serde_json::from_slice::<Fields>(body) else {
            return Self::default();
        };
        let status = code(fields.status);
        if matches!(status, Some(0)) {
            return Self::default();
        }
        let nested = fields
            .result
            .filter(|r| r.get().starts_with('{'))
            .and_then(|r| serde_json::from_str::<Fields>(r.get()).ok());
        Self {
            status,
            error: code(fields.error).or_else(|| code(nested.as_ref()?.error)),
            hint: fields.hint().or_else(|| nested.as_ref()?.hint()),
        }
    }
}

impl fmt::Display for Rejection {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.status {
            Some(status) => write!(f, "STATUS={status}")?,
            None => f.write_str("STATUS withheld")?,
        }
        if let Some(error) = self.error {
            write!(f, ", ERRCODE={error}")?;
        }
        if let Some(hint) = self.hint {
            write!(f, ", {hint}")?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numeric_codes_and_recognized_phrases_only() {
        for (body, expected) in [
            (
                r#"{"STATUS":"-1","ERRCODE":108,"ERRMSG":"a@example.org 密码错误"}"#,
                "STATUS=-1, ERRCODE=108, 服务提示核对学号和密码",
            ),
            (
                r#"{"STATUS":"5","result":{"ERRCODE":"7","msg":"登录过于频繁，private token"}}"#,
                "STATUS=5, ERRCODE=7, 服务提示限制登录次数或频率",
            ),
            (
                r#"{"STATUS":"3","message":"\u9a8c\u8bc1\u7801: secret"}"#,
                "STATUS=3, 服务提示需要额外验证",
            ),
            (
                r#"{"STATUS":"9","result":"其他原因\nprivate@example.org","sessionId":"session"}"#,
                "STATUS=9",
            ),
            (
                r#"{"STATUS":"private@example.org","ERRCODE":"1234567890","msg":"\u001b[31msecret"}"#,
                "STATUS withheld",
            ),
            (
                r#"{"STATUS":"1","ERRCODE":"12\nsecret","result":{"id":"9999"}}"#,
                "STATUS=1",
            ),
        ] {
            assert_eq!(Rejection::read(body.as_bytes()).to_string(), expected);
        }
    }
}
