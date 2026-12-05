package com.qaqh.harness.data.core

import kotlinx.serialization.json.Json

/** 公共 JSON 编解码器（供 Provider 配置、工具参数格式化、Ask 回答解析复用）。 */
val CoreJson: Json = Json {
    ignoreUnknownKeys = true
    isLenient = true
    explicitNulls = false
}
