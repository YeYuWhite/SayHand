# Third-party API setup

[中文](third-party-api.zh-CN.md)

The desktop model must support **image input and tool calls**. Connect a custom API in Settings or define it in settings.toml. Never put keys in settings.toml or URLs.

## Connect in Settings

1. Choose **Custom API** on the first-run account page. Existing users can choose the Custom API model or open Account in Settings.
2. Enter a profile name, format, API URL, model and key. Save multiple profiles and switch between them with Saved profiles. Responses, Chat Completions, Anthropic Messages and Gemini generateContent have explicit format choices.
3. Advanced options include reasoning effort, output token limit and a custom authentication header. Service default omits the reasoning parameter; the model must support any explicit effort selected. Native Anthropic/Gemini thinking budgets are not mapped.
4. Speech transcription offers typing only, hold-to-talk, and hands-free after a pause. Speech can use its own URL and key. The current transcription configuration is shared between custom profiles.
5. Click **Save and use**. Keys are encrypted with Windows DPAPI in the current user's `.sayhand` folder. Leave a stored key blank to retain it; changing the service URL requires re-entry. File-based setup can still use environment variables or an adjacent `.env`; `key_env` names the variable.

API and speech checks only read their model lists. Reachability does not certify inference or transcription, and saving does not submit a generation request.

Settings shows running, paused, listening and connection status. **Show status island** restores the island at the top of the screen; connecting a custom account and completing onboarding also restores it.

## Supported formats

| endpoint | POST path relative to url | Default authentication |
|---|---|---|
| responses | responses | Authorization: Bearer |
| chat_completions (alias: chat/completions) | chat/completions | Authorization: Bearer |
| messages (alias: anthropic) | messages | x-api-key and anthropic-version |
| generate_content (alias: gemini) | models/MODEL:generateContent, or streamGenerateContent?alt=sse | x-goog-api-key |

All four formats support screenshots, tool definitions/results, locally replayed conversation history, JSON, and SSE. Parallel chat tool calls and fragmented arguments are handled. Anthropic thinking signatures and Gemini thought signatures are retained in history. Reported usage is mapped to SayHand's cost ledger; omitted usage cannot be measured accurately.

The existing GET models, POST audio/transcriptions, and optional Realtime speech paths use the same URL joining rules. Realtime/WebRTC still requires the OpenAI speech protocol used by SayHand. Chat compatibility alone does not imply speech compatibility.

## OpenAI-compatible gateway

Replace the URL, model, and environment variable name:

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

api chooses the existing prompt/default family (openai or deepseek). endpoint independently chooses the HTTP format. For a Responses-compatible gateway, set endpoint to responses.

url accepts a base URL or a complete endpoint such as https://example.com/v1/chat/completions. Recognized complete endpoints infer the format unless endpoint is explicit. Gateway prefixes, version paths, and query parameters are preserved. No version prefix is invented; include the version required by your service.

Third parties default to HTTP with local history replay, so [model] session = true works without WebSockets. Set websocket = true only for a service implementing Responses WebSockets. Official OpenAI defaults remain unchanged. Third parties do not request the fast service tier by default.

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

Messages requires an output limit; it defaults to 8192 if omitted.

## Native Gemini

    [model]
    provider = "gemini"

    [provider.gemini]
    api = "openai"
    endpoint = "generate_content"
    url = "https://generativelanguage.googleapis.com/v1beta"
    model = "your-gemini-model"
    key_env = "GEMINI_API_KEY"

The configured model determines the model segment even when url is a complete generation endpoint. The key is sent in a header, never in the query.

## Azure and custom key headers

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

key_header overrides the header that carries the raw API key. Otherwise the defaults in the table apply. URLs containing credentials or fragments are rejected. ChatGPT plan authentication remains restricted to the official OpenAI Responses URL.

## Separate speech transcription

For an OpenAI-compatible audio service:

    [transcribe.openai]
    url = "https://speech.example.com/v1"
    key_env = "SPEECH_API_KEY"
    model = "whisper-1"
    streaming_model = ""
    languages = ["en"]
    keywords = ["SayHand"]

A single language uses the standard language form field; multilingual hints and keywords use prompt. Without independent speech settings, Responses/Chat Completions services can reuse their address and key. Anthropic/Gemini use the separate OpenAI speech configuration instead of reusing their text API credentials.

Third parties do not enable streaming transcription by default. If an existing settings file explicitly sets streaming_model, adjust it to the service's capabilities. Clicking the ball and typing lets you check the desktop model before configuring speech.

## Hands-free with third-party APIs

Hands-free detects speech and pauses locally, calls the configured transcription service, and sends the recognized text to the selected desktop model. It does not require OpenAI Realtime or switch to a cloud Live model. A compatible local service, such as a SenseVoice adapter, can keep raw audio on the PC.

For file-based setup, set these in the active provider:

    live = "transcribe"
    transcribe = "openai"

Configure `[transcribe.openai]` with the service URL, model and key variable. Set `streaming_model = ""` for a local batch service. SayHand does not install or launch that service.

This mode keeps the microphone open and treats recognized utterances as commands after a pause, without a separate model verdict about whom the speech addresses. Stop or double Esc pauses continuous listening; resume from the status island. Existing confirmations still apply. Audio stays local only when the transcription endpoint is local; the execution model still receives text and screenshots.

## Parameters and validation

Non-Responses requests omit store, service_tier, previous_response_id, and configuration_update. Non-default reasoning effort currently maps only to Chat Completions reasoning_effort; provider-specific Anthropic/Gemini thinking budgets are not exposed.

For Chat Completions, output limits use max_completion_tokens with GPT-5 or newer and o1/o3/o4 model names; other model names use max_tokens.

Tests use local HTTP fixtures for paths/authentication, JSON/SSE, streamed tool arguments, multi-turn results, signatures, and usage conversion. They do not use real credentials or billed inference to certify individual providers. Actual desktop performance depends on the model's vision and tool capabilities.
