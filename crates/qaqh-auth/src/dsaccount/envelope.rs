
use serde::Deserialize;
use serde::de::DeserializeOwned;
use serde_json::Value;

use crate::dsaccount::error::{DsCode, DsError, classify_biz_code};

#[derive(Debug, Deserialize)]
struct RawEnvelope {
    code: Option<i64>,
    #[serde(default)]
    msg: String,
    #[serde(default)]
    data: Option<RawData>,
}

#[derive(Debug, Deserialize)]
struct RawData {
    biz_code: Option<i64>,
    #[serde(default)]
    biz_msg: String,
    #[serde(default)]
    biz_data: Option<Value>,
}

pub fn parse<T: DeserializeOwned>(body: &str) -> Result<T, DsError> {
    let value = parse_value(body)?;
    serde_json::from_value(value)
        .map_err(|error| DsError::new(DsCode::Protocol, format!("业务载荷形状不符: {error}")))
}

pub fn parse_value(body: &str) -> Result<Value, DsError> {
    let raw: RawEnvelope = serde_json::from_str(body)
        .map_err(|error| DsError::new(DsCode::Protocol, format!("信封解析失败: {error}")))?;
    let Some(code) = raw.code else {
        return Err(DsError::new(DsCode::Protocol, "信封缺少 code 字段"));
    };
    if code != 0 {
        return Err(DsError::new(classify_biz_code(code), raw.msg));
    }
    let Some(data) = raw.data else {
        return Err(DsError::new(DsCode::Protocol, "信封缺少 data 字段"));
    };
    let Some(biz_code) = data.biz_code else {
        return Err(DsError::new(DsCode::Protocol, "信封缺少 data.biz_code 字段"));
    };
    if biz_code != 0 {
        return Err(DsError::new(classify_biz_code(biz_code), data.biz_msg));
    }
    Ok(data.biz_data.unwrap_or(Value::Null))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dsaccount::error::DsCode;

    const AUTH_INIT_OK: &str = r#"{"code":0,"msg":"","data":{"biz_code":0,"biz_msg":"","biz_data":{"authorize_url":"https://platform.deepseek.com/dsh/authorize?authorize_id=qJPrcQ5oFxpKSOg7nTa3nrO01lPFsI3BV7AHeSyDQ6U","authorize_id":"qJPrcQ5oFxpKSOg7nTa3nrO01lPFsI3BV7AHeSyDQ6U","expires_in":600}}}"#;

    #[derive(Debug, Deserialize, PartialEq)]
    struct AuthInit {
        authorize_url: String,
        authorize_id: String,
        expires_in: u64,
    }

    #[test]
    fn success_unwraps_biz_data() {
        let init: AuthInit = parse(AUTH_INIT_OK).expect("init 必须能解出");
        assert_eq!(init.expires_in, 600);
        assert_eq!(init.authorize_id.len(), 43);
        assert_eq!(
            init.authorize_url,
            "https://platform.deepseek.com/dsh/authorize?authorize_id=qJPrcQ5oFxpKSOg7nTa3nrO01lPFsI3BV7AHeSyDQ6U"
        );

    }

    #[test]
    fn top_level_business_code_wins_and_40003_means_reauth() {
        let body =
            r#"{"code":0,"msg":"","data":{"biz_code":40003,"biz_msg":"invalid authorization"}}"#;
        let error = parse_value(body).expect_err("40003 必须报错");
        assert_eq!(error.code(), DsCode::Unauthorized);
        assert!(error.requires_reauth());
        assert_eq!(error.message(), "invalid authorization");

        let other = r#"{"code":0,"msg":"","data":{"biz_code":10001,"biz_msg":"订单不存在"}}"#;
        let error = parse_value(other).expect_err("非零 biz_code 必须报错");
        assert_eq!(error.code(), DsCode::Business(10001));
        assert!(!error.requires_reauth());
    }

    #[test]
    fn platform_level_failure_without_data_is_reported_with_its_message() {
        let body = r#"{"code":50000,"msg":"internal error"}"#;
        let error = parse_value(body).expect_err("非零 code 必须报错");
        assert_eq!(error.code(), DsCode::Business(50_000));
        assert_eq!(error.message(), "internal error");
    }

    #[test]
    fn malformed_body_is_a_protocol_failure_not_a_reauth() {
        let error = parse_value("<html>502 Bad Gateway</html>").expect_err("非 JSON 必须报错");
        assert_eq!(error.code(), DsCode::Protocol);
        assert!(!error.requires_reauth(), "网关页不等于凭据失效");
    }

    #[test]
    fn null_biz_data_is_accepted_for_acknowledgement_shaped_calls() {

        let body = r#"{"code":0,"msg":"","data":{"biz_code":0,"biz_msg":"","biz_data":null}}"#;
        assert_eq!(parse_value(body).expect("null 载荷合法"), Value::Null);
        let unit: () = parse(body).expect("投影成 () 也必须成立");
        assert_eq!(unit, ());
    }

    #[test]
    fn the_response_of_a_revoked_token_is_a_reauth_not_a_business_error() {

        let body = r#"{"code":40003,"msg":"Authorization Failed (invalid token)","data":null}"#;
        let error = parse_value(body).expect_err("失效必须报错");
        assert_eq!(error.code(), DsCode::Unauthorized);
        assert!(error.requires_reauth(), "顶层 code 里的 40003 也要被认出来");
        assert_eq!(error.message(), "Authorization Failed (invalid token)");
    }

    #[test]
    fn non_envelope_json_without_code_or_biz_code_fails_closed() {
        for body in [
            "{}",
            r#"{"error":"upstream gateway error"}"#,
            r#"{"code":0,"msg":""}"#,
            r#"{"code":0,"msg":"","data":{"biz_msg":"missing biz_code"}}"#,
        ] {
            let error = parse_value(body).expect_err("缺字段必须 Fail-Closed");
            assert_eq!(error.code(), DsCode::Protocol, "{body}");
            assert!(!error.requires_reauth());
        }
    }
}
