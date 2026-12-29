# 第三方 API 接入

SayHand 的桌面操作模型需要支持**图片输入和工具调用**。可在设置窗口直接连接第三方 API，也可编辑 settings.toml。不要把 Key 写入 settings.toml 或 URL。

## 在设置窗口连接

1. 初次启动时，在“连接账号”中选择“第三方 API”；已经配置过的用户，在设置中选择“第三方 API”模型或打开“账号”。
2. 填写配置名称、协议、API 地址、模型和 Key。支持保存多份配置，再从“已有配置”切换。Responses、Chat Completions、Anthropic Messages、Gemini generateContent 均有明确选项。
3. “高级选项”可以设置推理档位、Responses/Chat Completions 服务层级、输出 Token 上限和自定义鉴权头。推理档位选“服务默认”时不发送推理参数；模型需要支持所选档位和服务层级。Anthropic/Gemini 的专用思考预算尚未映射。
4. “语音转写服务”可选择仅打字、按住快捷键说话，或“免按键，停顿后执行”。模型服务与转写服务可以使用不同的地址和 Key；当前转写配置在第三方配置之间共用。
5. 点击“保存并使用”。Key 通过 Windows DPAPI 加密保存在当前用户的 `.sayhand` 目录；再次编辑时留空会保留已保存的 Key，更改服务地址需要重新输入并使用不同的凭据槽。由手工配置继承而来的其他凭据名称不会被 GUI 覆盖。通过文件配置时仍可使用环境变量或同目录 `.env`，`key_env` 填变量名。

“测试 API 地址”和“测试转写服务”只读取各自的模型列表，不发起生成或音频转写。提示“接口可达”只说明模型列表接口可用，实际识别和执行需要另行测试。保存不会自动验证生成。

设置底部显示程序、暂停、聆听或连接中断状态，并提供“显示状态岛”恢复入口。连接第三方账号、完成初始引导后会恢复屏幕顶部的状态岛。

## 支持范围

| endpoint | 请求地址，相对于 url | 鉴权默认值 |
|---|---|---|
| responses | POST responses | Authorization: Bearer |
| chat_completions（也接受 chat/completions） | POST chat/completions | Authorization: Bearer |
| messages（也接受 anthropic） | POST messages | x-api-key，加 anthropic-version |
| generate_content（也接受 gemini） | POST models/模型:generateContent；流式时为 streamGenerateContent?alt=sse | x-goog-api-key |

四种协议均转换截图、工具定义、工具结果和多轮历史；支持 JSON 和 SSE 返回。Chat Completions 支持并行工具调用和分段参数；Anthropic/Gemini 的签名思考内容会随历史保留。用量会转换为 SayHand 的费用统计格式；第三方未返回的用量无法准确估算。

现有的 GET models、POST audio/transcriptions 和可选的 Realtime 语音使用同一套地址拼接规则。Realtime/WebRTC 仍要求服务端实现 SayHand 所用的 OpenAI 语音协议；支持聊天接口不代表支持实时语音。

## OpenAI 兼容服务

将示例地址、模型名和变量名替换为自己的配置：

    [model]
    provider = "gateway"

    [provider.gateway]
    api = "openai"
    endpoint = "chat_completions"
    url = "https://example.com/v1"
    model = "your-vision-model"
    key_env = "GATEWAY_API_KEY"
    max_output_tokens = 8192
    live = ""

api 继续选择原有的提示词和默认值家族（openai/deepseek）；endpoint 选择实际 HTTP 协议，不必根据模型的厂商更改 api。兼容 Responses 的服务将 endpoint 改为 responses 即可。

url 也可填 https://example.com/v1/chat/completions 等完整端点；不重复追加端点，未写 endpoint 时还会自动推断。保留显式的 /v1、/v1beta 和网关前缀，不擅自补版本。根地址必须包含服务实际需要的版本路径。

第三方默认不启用 WebSocket，而是在 HTTP 请求中重发本机保留的历史；[model] session = true 仍然有效。只有明确支持 Responses WebSocket 的服务才设置 websocket = true。官方 OpenAI 的默认连接方式不变。第三方默认不请求 fast 服务层级。

## Anthropic Messages

    [model]
    provider = "claude"

    [provider.claude]
    api = "openai"
    endpoint = "messages"
    url = "https://api.anthropic.com/v1"
    model = "your-claude-model"
    key_env = "ANTHROPIC_API_KEY"
    max_output_tokens = 8192

Messages 要求输出 token 上限，未设置时使用 8192。只有支持图片和工具的模型适用于桌面操作。

## Gemini 原生接口

    [model]
    provider = "gemini"

    [provider.gemini]
    api = "openai"
    endpoint = "generate_content"
    url = "https://generativelanguage.googleapis.com/v1beta"
    model = "your-gemini-model"
    key_env = "GEMINI_API_KEY"

模型名来自 model；即使 url 填了完整的 models/旧模型:generateContent，也按当前 model 生成请求地址。Key 放在请求头，不放入查询参数。

## Azure 和自定义鉴权头

    [model]
    provider = "azure"

    [provider.azure]
    api = "openai"
    endpoint = "chat_completions"
    url = "https://example.openai.azure.com/openai/deployments/your-deployment?api-version=YOUR_API_VERSION"
    model = "your-deployment"
    key_env = "AZURE_OPENAI_API_KEY"
    key_header = "api-key"
    websocket = false

key_header 指定传递原始 API Key 的请求头；默认使用上表中的鉴权方式。查询参数会保留，URL 不能包含 Key、口令、访问令牌或 # 片段。ChatGPT 订阅登录仅适用于官方 OpenAI Responses 地址。

## 第三方语音转写

文字/视觉接口和语音可以使用不同的服务。支持 OpenAI 音频转写的服务可配置：

    [transcribe.openai]
    url = "https://speech.example.com/v1"
    key_env = "SPEECH_API_KEY"
    model = "whisper-1"
    streaming_model = ""
    languages = ["zh"]
    keywords = ["SayHand"]

单个语言作为标准 language 表单字段发送；多个语言和关键词放入 prompt。未设置独立地址时，Responses/Chat Completions 服务可复用当前地址和 Key。Anthropic/Gemini 默认使用独立的 OpenAI 语音配置，不会把它们的 Key 当作 OpenAI Key。

第三方默认不尝试实时转写；现有设置文件中如果明确写了 streaming_model，也请按服务能力修改。可以先点小球打字验证文字/视觉服务，再配置语音。

## 第三方免按键语音

第三方账号的“免按键”使用本机检测语音和停顿，再调用上面的转写接口；识别文字交给当前桌面模型。它不要求服务商支持 OpenAI Realtime，也不会因为切换说话方式而请求云端 Live 模型。转写服务可以运行在本机，例如提供兼容接口的 SenseVoice 服务。

文件配置时，在当前 provider 中设置：

    live = "transcribe"
    transcribe = "openai"

再为 `[transcribe.openai]` 填写地址、模型和 Key 变量名；本机服务的 `streaming_model` 应设为 `""`。这些设置并不安装或启动本机转写服务，需要先准备对应服务。

开启后会持续使用麦克风，停顿后把识别到的话当作指令；不额外调用模型判断是不是对助手说话。点击“停止”或连按两次 Esc 可暂停持续聆听，通过状态岛继续。发送、删除等操作仍沿用原有的确认流程。只有转写地址在本机时，原始音频才留在本机；执行模型仍会收到文字和截图。

## 参数与验证

第三方聊天请求不携带 Responses 专属的 store、service_tier、previous_response_id 或 configuration_update。非默认的 reasoning effort 目前只映射到 Chat Completions 的 reasoning_effort；Anthropic/Gemini 的专用思考预算不在此配置范围。

Chat Completions 的输出上限按模型名适配：GPT-5 及更新版本、o1/o3/o4 使用 max_completion_tokens，其他模型名使用 max_tokens。

仓库内的测试使用本机模拟 HTTP 服务，覆盖实际请求路径和鉴权、JSON/SSE、流式工具参数、多轮结果回传、签名和用量转换。没有使用真实 Key 或付费推理验证特定服务商。模型是否会正确操作电脑仍取决于其视觉和工具调用能力。
