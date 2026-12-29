//! What the settings window shows and changes: the accounts, which of them is used, and how the user is heard. Everything else is in the
//! settings file. Keys are kept apart from it, see `key::Safe`, and so is what is known about the user, see `memory`.
use crate::config::{Api, AuthMode, Config, DEEPSEEK, FAST, GPT_LIVE, Lang, OPENAI, Provider, STANDARD, Speed, TRANSCRIBE, with_line, without_line};
use crate::key::{Key, Safe};
use crate::memory::{self, Memory};
use crate::prompts::{Home, read_text, write_text};
use crate::ui::t;
use crate::{chatgpt, keys};
use crate::endpoint::{self, Endpoint};
use anyhow::{Context, Result, anyhow};
use reqwest::StatusCode;
use serde_json::{Value, json};
use serde::Deserialize;
use std::time::Duration;

const CUSTOM: &str = "thirdparty";

/// Keys arrive only from the local settings form. Never derive Debug or return them to the page.
#[derive(Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct CustomAccount {
    pub name: String,
    pub endpoint: Option<Endpoint>,
    pub url: String,
    pub model: String,
    pub key: String,
    pub key_header: String,
    pub max_output_tokens: Option<u32>,
    pub effort: String,
    pub tier: String,
    pub speech_mode: String,
    pub speech_model: String,
    /// None means an older client omitted the field; Some("") explicitly selects batch transcription.
    pub speech_streaming_model: Option<String>,
    pub speech_url: String,
    pub speech_key: String,
}

impl Default for CustomAccount {
    fn default() -> Self {
        Self { name: CUSTOM.into(), endpoint: Some(Endpoint::ChatCompletions), url: String::new(), model: String::new(), key: String::new(), key_header: String::new(), max_output_tokens: Some(8192), effort: String::new(), tier: String::new(), speech_mode: "off".into(), speech_model: String::new(), speech_streaming_model: None, speech_url: String::new(), speech_key: String::new() }
    }
}

fn custom(cfg: &Config) -> Option<Provider> {
    if Api::named(&cfg.provider.name).is_none() { Some(cfg.provider.clone()) }
    else { cfg.named(&cfg.model.custom_provider).ok().or_else(|| cfg.custom_providers().into_iter().next()) }
}

fn active(cfg: &Config) -> &'static str {
    if Api::named(&cfg.provider.name).is_none() { "custom" } else if cfg.provider.api == Api::DeepSeek { "deepseek" } else { "gpt" }
}

/// The accounts, as the page of the window calls them.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Who {
    DeepSeek,
    /// A ChatGPT plan.
    Plan,
    /// A key for OpenAI's API.
    Api,
}

impl Who {
    pub fn named(s: &str) -> Option<Self> {
        Some(match s {
            "deepseek" => Self::DeepSeek,
            "plan" => Self::Plan,
            "api" => Self::Api,
            _ => return None,
        })
    }

    fn name(self) -> &'static str {
        match self {
            Self::DeepSeek => "deepseek",
            Self::Plan => "plan",
            Self::Api => "api",
        }
    }

    fn api(self) -> Api {
        if self == Self::DeepSeek { Api::DeepSeek } else { Api::OpenAi }
    }
}

/// Which accounts there are.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct Has {
    deepseek: bool,
    plan: bool,
    api: bool,
}

impl Has {
    fn of(cfg: &Config) -> Self {
        let key = |api: &str| cfg.named(api).is_ok_and(|p| cfg.key(&p.key_env).is_ok());
        Self { deepseek: key(DEEPSEEK), plan: chatgpt::signed_in(), api: key(OPENAI) }
    }

    fn has(&self, who: Who) -> bool {
        match who {
            Who::DeepSeek => self.deepseek,
            Who::Plan => self.plan,
            Who::Api => self.api,
        }
    }
}

/// The account this provider needs. One the user has named needs its own key.
fn needs(p: &Provider) -> Who {
    match (p.api, p.auth) {
        (Api::DeepSeek, _) => Who::DeepSeek,
        (Api::OpenAi, AuthMode::Chatgpt) => Who::Plan,
        (Api::OpenAi, AuthMode::ApiKey) => Who::Api,
    }
}

/// Who hears the user when they work on a ChatGPT plan, which does not pay for speech: whoever the settings name, if there is a key for them,
/// otherwise whoever there is a key for.
fn voice(p: &Provider, has: Has) -> Option<Who> {
    if !p.live.is_empty() && has.api {
        return Some(Who::Api);
    }
    let wanted = if p.transcribe.trim().eq_ignore_ascii_case(DEEPSEEK) { Who::DeepSeek } else { Who::Api };
    [wanted, Who::DeepSeek].into_iter().find(|w| has.has(*w))
}

fn fit_to(p: &mut Provider, has: Has) {
    if needs(p) != Who::Plan {
        return;
    }
    let v = voice(p, has);
    if v != Some(Who::Api) {
        p.live.clear();
    }
    if v == Some(Who::DeepSeek) {
        p.transcribe = DEEPSEEK.into();
    }
}

/// Without a key for speech the plan still works, with whatever there is instead.
pub fn fit(cfg: &mut Config) {
    let has = Has::of(cfg);
    fit_to(&mut cfg.provider, has);
}

/// What can be used if this account is gone, the most similar one first.
fn instead(gone: Who, has: Has) -> Option<Who> {
    let order = match gone {
        Who::Plan => [Who::Api, Who::DeepSeek],
        Who::Api => [Who::Plan, Who::DeepSeek],
        Who::DeepSeek => [Who::Plan, Who::Api],
    };
    order.into_iter().find(|w| has.has(*w))
}

/// Lines of the settings file: section, key and value as it is written there.
type Lines = Vec<(String, &'static str, String)>;

fn text(s: &str) -> String {
    Value::from(s).to_string()
}

fn use_it(who: Who) -> Lines {
    let mut l = vec![("model".into(), "provider", text(who.api().name()))];
    if who != Who::DeepSeek {
        l.push(("provider.openai".into(), "auth", text(if who == Who::Plan { "chatgpt" } else { "api_key" })));
    }
    l
}

/// Who writes down what is said to a ChatGPT plan. Only OpenAI has something that listens all the time without a model of DeepSeek beside it.
fn hear_with(who: Who) -> Lines {
    let mut l = vec![("provider.openai".into(), "transcribe", text(who.api().name()))];
    if who != Who::Api {
        l.push(("provider.openai".into(), "live", text("")));
    }
    l
}

/// Whether the microphone is always open, for every provider there is: whoever changes the model goes on talking as before.
fn talk(always: bool, cfg: &Config) -> Lines {
    if active(cfg) == "custom" {
        return vec![(format!("provider.{}", cfg.provider.name), "live", text(if always { TRANSCRIBE } else { "" }))];
    }
    let own = Some(cfg.provider.name.as_str()).filter(|n| Api::named(n).is_none());
    let one = |name: &str| {
        let p = cfg.named(name).ok()?;
        let live = match p.api {
            _ if !always => "",
            // whatever the user has written there themselves
            Api::OpenAi if !p.live.is_empty() => &p.live,
            Api::OpenAi => GPT_LIVE,
            Api::DeepSeek => DEEPSEEK,
        };
        Some((format!("provider.{name}"), "live", text(live)))
    };
    [OPENAI, DEEPSEEK].into_iter().chain(own).filter_map(one).collect()
}

/// What was pressed, as lines of the settings. None: there is no such thing.
fn chosen(id: &str, value: &str, cfg: &Config) -> Option<Lines> {
    let line = |section: &str, key: &'static str, value: &str| vec![(section.to_string(), key, text(value))];
    Some(match (id, value) {
        ("use", "gpt") => line("model", "provider", OPENAI),
        ("use", "deepseek") => line("model", "provider", DEEPSEEK),
        ("use", "custom") => line("model", "provider", &custom(cfg)?.name),
        ("voice", _) => hear_with(Who::named(value).filter(|w| *w != Who::Plan)?),
        // only OpenAI has two speeds
        ("speed", "fast" | "normal") => line(&format!("provider.{}", gpt(cfg)), "tier", if value == "fast" { FAST } else { STANDARD }),
        ("pointer", "fast" | "slow") => line("mouse", "speed", value),
        ("lang", "zh" | "en") => line("app", "language", value),
        ("mic", _) => line("audio", "microphone", value),
        ("mode", "key" | "open") => talk(value == "open", cfg),
        ("key", _) if keys::to_hold(value).is_some() => line("hotkeys", "talk", value),
        _ => return None,
    })
}

/// The provider that is meant by "GPT": one the user has named counts while it is in use.
fn gpt(cfg: &Config) -> &str {
    if cfg.provider.api == Api::OpenAi { &cfg.provider.name } else { OPENAI }
}

pub struct Accounts(pub Home);

impl Accounts {
    /// The settings as they are. If they cannot be read, the window still opens: it is where they can be reset.
    fn config(&self) -> Config {
        Config::load(&self.0.settings(), None, None).unwrap_or_else(|_| Config::delivered()).beside(&self.0.0)
    }

    /// The account in use is there.
    pub fn ready(&self) -> bool {
        let cfg = self.config();
        let own = Api::named(&cfg.provider.name).is_none();
        if own && cfg.provider.auth == AuthMode::ApiKey { cfg.key(&cfg.provider.key_env).is_ok() } else { Has::of(&cfg).has(needs(&cfg.provider)) }
    }

    pub fn apply_proxy(&self) {
        if let Ok(cfg) = Config::load(&self.0.settings(), None, None) {
            crate::proxy::set(cfg.proxy);
        }
    }

    pub fn lang(&self) -> Lang {
        self.config().lang()
    }

    /// As it stands in the settings.
    pub fn microphone(&self) -> String {
        self.config().audio.microphone
    }

    /// Whose model is at work.
    pub fn api(&self) -> Api {
        self.config().provider.api
    }

    /// Everything the page shows. `mics`: the microphones there are.
    pub fn state(&self, mics: &[String]) -> Value {
        let cfg = self.config();
        let has = Has::of(&cfg);
        let openai = cfg.named(OPENAI).unwrap_or_default();
        let account = needs(&openai);
        let own = custom(&cfg);
        let custom_has_key = own.as_ref().is_some_and(|p| cfg.key(&p.key_env).is_ok());
        let speech = own.as_ref().filter(|p| !p.transcribe.is_empty()).and_then(|p| {
            let mut cfg = cfg.clone();
            cfg.provider = p.clone();
            // The form edits stored settings, not the mode-gated runtime transcription model.
            cfg.provider.live.clear();
            cfg.transcriber().ok()
        });
        let custom_state = match &own {
            Some(p) => json!({"name": p.name, "endpoint": p.endpoint.name(), "url": p.url, "model": p.model, "effort": p.effort, "tier": p.tier, "speech_mode": if p.live == TRANSCRIBE { "open" } else if p.transcribe.is_empty() { "off" } else { "key" }, "key_present": custom_has_key && p.key_env == crate::config::custom_key_env(&p.name, &p.url), "key_header": p.key_header.as_deref().unwrap_or(""), "max_output_tokens": p.max_output_tokens,
                "speech_model": speech.as_ref().map_or("", |t| t.model.as_str()), "speech_streaming_model": speech.as_ref().map_or("", |t| t.streaming_model.as_str()), "speech_url": speech.as_ref().map_or("", |t| t.url.as_str()), "speech_key_present": speech.as_ref().is_some_and(|t| cfg.key(&t.key_env).is_ok())}),
            None => json!({"name": CUSTOM, "endpoint": "chat_completions", "url": "", "model": "", "effort": "", "tier": "", "speech_mode": "off", "key_present": false, "key_header": "", "max_output_tokens": 8192, "speech_model": "", "speech_streaming_model": "", "speech_url": "", "speech_key_present": false}),
        };
        let gives = |id: &str, name: &str, value: &str, options: [[&str; 2]; 2]| json!({"id": id, "name": name, "value": value, "options": options});
        // what comes of it with the accounts there are
        let mut now = cfg.provider.clone();
        fit_to(&mut now, has);
        let mic = &cfg.audio.microphone;
        // the settings may name only a part of it
        let mic = mics.iter().find(|m| !mic.is_empty() && m.to_lowercase().contains(&mic.to_lowercase())).unwrap_or(mic);
        let mut rows = vec![json!({"id": "use", "name": "model", "value": active(&cfg), "options": [["gpt", "GPT"], ["deepseek", "DeepSeek"], ["custom", "thirdParty"]]})];
        if active(&cfg) != "custom" && cfg.provider.api == Api::OpenAi && !cfg.provider.tier.is_empty() {
            rows.push(gives("speed", "speed", if [FAST, "priority"].contains(&cfg.provider.tier.as_str()) { "fast" } else { "normal" }, [["normal", "normal"], ["fast", "quick"]]));
        }
        rows.push(gives("pointer", "pointer", if cfg.mouse.speed == Speed::Slow { "slow" } else { "fast" }, [["slow", "slow"], ["fast", "fast"]]));
        json!({
            "use": active(&cfg),
            "gpt": account.name(),
            "registered": chatgpt::registered(),
            "voice": voice(&openai, has).map_or("", Who::name),
            "acc": {"deepseek": has.deepseek, "plan": has.plan, "api": has.api, "custom": custom_has_key},
            "custom": custom_state,
            "custom_profiles": cfg.custom_providers().iter().map(|p| &p.name).collect::<Vec<_>>(),
            "lang": cfg.lang().name(),
            "rows": rows,
            "talk": {
                "mode": if now.live.is_empty() { "key" } else { "open" },
                // a ChatGPT plan does not pay for something that listens all the time
                "needs": if needs(&cfg.provider) == Who::Plan && !has.api { "api" } else { "" },
                "key": cfg.hotkeys.talk, "name": keys::pretty(&cfg.hotkeys.talk),
                "mic": mic, "mics": mics,
                "typing_only": cfg.typing_only(),
                "transcription": cfg.hears_all(),
                "cloud_live": cfg.duplex().is_some(),
                "speech_configured": cfg.transcriber().ok().is_some_and(|t| !cfg.typing_only() && cfg.key(&t.key_env).is_ok()),
                "local_speech": cfg.transcriber().ok().is_some_and(|t| reqwest::Url::parse(&t.url).ok().is_some_and(|u| matches!(u.host_str(), Some("127.0.0.1" | "localhost" | "::1")))),
            },
            "prefs": {"lines": memory::lines(&self.preferences()).collect::<Vec<_>>(), "most": memory::MOST, "log": Self::memory().is_ok_and(|m| m.any())},
        })
    }

    /// What is known about the user. How long records are kept makes no difference here.
    fn memory() -> Result<Memory> {
        Memory::usual(0).context(NO_HOME)
    }

    /// The user's own preferences, one in each line.
    pub fn preferences(&self) -> String {
        Self::memory().map(|m| m.preferences()).unwrap_or_default()
    }

    /// Whoever is at work reads them again before the next step. Empty: there are none any more.
    pub fn set_preferences(&self, text: &str) -> Result<()> {
        Self::memory()?.set_preferences(text)
    }

    /// Delete what was done on the days before and today; whoever is at work forgets it, too.
    pub fn clear_history(&self) -> Result<()> {
        Self::memory()?.clear()
    }

    fn write(&self, lines: Lines) -> Result<()> {
        let path = self.0.settings();
        let mut all = read_text(&path)?;
        for (section, key, value) in lines {
            all = with_line(&all, &section, key, &value).map_err(anyhow::Error::msg)?;
        }
        Config::from_text(&all).map_err(anyhow::Error::msg)?;
        write_text(&path, &all)
    }

    pub fn set(&self, id: &str, value: &str) -> Result<()> {
        if id == "custom-profile" {
            let cfg = self.config();
            let own = cfg.custom_providers().into_iter().find(|p| p.name == value).context("第三方配置不存在")?;
            cfg.key(&own.key_env).context("请先为该配置填写 API Key")?;
            return self.write(vec![("model".into(), "provider", text(value)), ("model".into(), "custom_provider", text(value))]);
        }
        if id == "use" && value == "custom" {
            let cfg = self.config();
            let own = custom(&cfg).context("请先配置第三方 API")?;
            cfg.key(&own.key_env).context("请先为第三方 API 填写 Key")?;
        }
        if id == "mode" && value == "open" && active(&self.config()) == "custom" {
            let cfg = self.config();
            if cfg.typing_only() || cfg.transcriber().ok().is_none_or(|t| cfg.key(&t.key_env).is_err()) {
                return Err(anyhow!(t("请先在第三方 API 页面配置语音转写服务", "Configure speech transcription on the third-party API page first")));
            }
        }
        if id == "gpt" && let Some(who) = Who::named(value).filter(|w| *w != Who::DeepSeek) {
            return self.write(self.switch(who));
        }
        self.write(chosen(id, value, &self.config()).with_context(|| format!("{id} = {value}"))?)
    }

    /// Use this account. What was only right for the plan does not stay behind.
    fn switch(&self, who: Who) -> Lines {
        let mut l = use_it(who);
        if who == Who::Api && self.config().named(OPENAI).is_ok_and(|p| needs(&p) == Who::Plan) {
            l.extend(hear_with(who));
        }
        l
    }

    /// Everything as it was delivered, but whoever is connected stays, and so do who is used and the language.
    pub fn reset(&self) -> Result<()> {
        let cfg = self.config();
        let original = read_text(&self.0.settings())?;
        self.0.restore()?;
        if !cfg.custom_providers().is_empty() {
            // Custom endpoints have no delivered defaults. Keep all profiles, even while an official account is selected.
            let mut reset: toml::Table = toml::from_str(&read_text(&self.0.settings())?)?;
            let before: toml::Table = toml::from_str(&original)?;
            if let Some(providers) = before.get("provider").and_then(toml::Value::as_table) {
                let target = reset.entry("provider").or_insert_with(|| toml::Value::Table(Default::default())).as_table_mut().context("provider table")?;
                for p in cfg.custom_providers() {
                    if let Some(value) = providers.get(&p.name) { target.insert(p.name, value.clone()); }
                }
            }
            if let Some(value) = before.get("transcribe") { reset.insert("transcribe".into(), value.clone()); }
            let reset = toml::to_string_pretty(&reset)?;
            let remembered = custom(&cfg).map(|p| p.name).unwrap_or_default();
            let reset = with_line(&reset, "model", "custom_provider", &text(&remembered)).map_err(anyhow::Error::msg)?;
            write_text(&self.0.settings(), &reset)?;
        }
        if active(&cfg) == "custom" {
            return self.write(vec![("model".into(), "provider", text(&cfg.provider.name)), ("app".into(), "language", text(cfg.app.language.name()))]);
        }
        let mut l = use_it(needs(&cfg.provider));
        l.push(("app".into(), "language", text(cfg.app.language.name())));
        self.write(l)
    }

    /// Try the key, keep it, and use it. `to`: "voice", only to hear the user, "open", the same, and all the time. The error is for the page.
    pub async fn connect(&self, who: Who, key: &str, to: &str) -> Result<(), String> {
        let p = self.config().named(who.api().name())?;
        let sane = Key::from(&p.key_env, key).map_err(|_| t(BAD_KEY.0, BAD_KEY.1))?;
        try_key(&p, &sane).await?;
        let keep = || -> Result<()> {
            Safe::usual().context(NO_HOME)?.put(&p.key_env, key)?;
            self.write(match to {
                "voice" => hear_with(who),
                "open" => [hear_with(who), talk(true, &self.config())].concat(),
                _ => self.switch(who),
            })
        };
        keep().map_err(|e| format!("{e:#}"))
    }

    /// The user has signed in with ChatGPT.
    pub fn signed_in(&self) -> Result<()> {
        self.write(use_it(Who::Plan))
    }

    pub async fn cut(&self, who: Who) -> Result<()> {
        let cfg = self.config();
        if who == Who::Plan {
            chatgpt::logout().await?;
        } else {
            let p = cfg.named(who.api().name()).map_err(|e| anyhow!(e))?;
            Safe::usual().context(NO_HOME)?.cut(&p.key_env, &cfg.env_file)?;
        }
        if needs(&cfg.provider) == who && let Some(other) = instead(who, Has::of(&cfg)) {
            self.write(self.switch(other))?;
        }
        Ok(())
    }

    /// What is left on the DeepSeek account; None: not known.
    pub async fn balance(&self) -> Option<String> {
        let cfg = self.config();
        let p = cfg.named(DEEPSEEK).ok()?;
        let r = client().ok()?.get(p.at("user/balance")).header("authorization", cfg.key(&p.key_env).ok()?.bearer()).send().await.ok()?;
        left(&serde_json::from_str(&r.text().await.ok()?).ok()?)
    }

    /// Save locally and use this provider. This does not submit inference or claim the API was tested.
    pub fn save_custom(&self, form: CustomAccount) -> Result<(), String> {
        let safe = Safe::usual().ok_or_else(|| NO_HOME.to_string())?;
        self.save_custom_in(form, &safe)
    }

    fn save_custom_in(&self, form: CustomAccount, safe: &Safe) -> Result<(), String> {
        let (settings, key_env, speech_env) = self.custom_settings(&form, safe)?;
        if !form.key.trim().is_empty() { safe.put(&key_env, &form.key).map_err(|_| t("无法安全保存 API Key", "Could not securely save the API key").to_string())?; }
        if form.speech_mode != "off" && !form.speech_key.trim().is_empty() { safe.put(&speech_env, &form.speech_key).map_err(|_| t("无法安全保存语音 Key", "Could not securely save the speech key").to_string())?; }
        write_text(&self.0.settings(), &settings).map_err(|_| t("无法写入设置文件", "Could not write settings").to_string())
    }

    /// Validate first. No credentials or files are changed by validation or connection tests.
    fn custom_settings(&self, form: &CustomAccount, safe: &Safe) -> Result<(String, String, String), String> {
        let name = form.name.trim();
        if name.is_empty() || name.len() > 64 || Api::named(name).is_some() || !name.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-')) {
            return Err(t("第三方配置名称只能包含字母、数字、下划线和短横线", "Use letters, digits, underscores or hyphens for the provider name").into());
        }
        let url = form.url.trim();
        endpoint::validate_url(url)?;
        let model = form.model.trim();
        if model.is_empty() { return Err(t("请填写支持图片和工具调用的模型名称", "Enter a model supporting images and tools").into()); }
        let endpoint = form.endpoint.or_else(|| Endpoint::from_url(url)).unwrap_or(Endpoint::ChatCompletions);
        let cfg = self.config();
        let old = cfg.named(name).ok();
        // Config table names compare case-insensitively. Reuse the canonical spelling.
        let name = old.as_ref().map_or(name, |p| p.name.as_str());
        if !matches!(form.tier.trim(), "" | "auto" | "default" | "priority" | "flex" | "fast")
            || (!form.tier.trim().is_empty() && !matches!(endpoint, Endpoint::Responses | Endpoint::ChatCompletions)) {
            return Err(t("该协议不支持所选服务层级", "Service tier is not supported by this protocol").into());
        }
        if form.key.trim().is_empty() && !old.as_ref().is_some_and(|p| p.url.trim_end_matches('/') == url.trim_end_matches('/')) {
            return Err(t("新增或更改服务地址时，请重新填写 API Key", "Enter the API key when adding or changing the service URL").into());
        }
        let new_key_env = crate::config::custom_key_env(name, url);
        let speech_env = new_key_env.replace("_API_KEY", "_SPEECH_KEY");
        // Do not write to arbitrary names inherited from a hand-edited profile or the official API.
        let key_env = new_key_env.as_str();
        if form.key.trim().is_empty() && !old.as_ref().is_some_and(|p| p.key_env == key_env) {
            return Err(t("请为此独立配置重新输入 API Key", "Re-enter the API key for this isolated profile").into());
        }
        if form.key.trim().is_empty() {
            if safe.get(key_env).filter(|k| !k.is_empty()).is_none() && cfg.key(key_env).is_err() {
                return Err(t("请填写 API Key", "Enter an API key").into());
            }
        } else {
            Key::from(key_env, &form.key).map_err(|_| t(BAD_KEY.0, BAD_KEY.1).to_string())?;
        }
        let mut lines = vec![
            ("model".into(), "provider", text(name)),
            ("model".into(), "custom_provider", text(name)),
            (format!("provider.{name}"), "api", text(old.as_ref().map_or(OPENAI, |p| p.api.name()))),
            (format!("provider.{name}"), "auth", text("api_key")),
            (format!("provider.{name}"), "endpoint", text(endpoint.name())),
            (format!("provider.{name}"), "url", text(url)),
            (format!("provider.{name}"), "model", text(model)),
            (format!("provider.{name}"), "effort", text(form.effort.trim())),
            (format!("provider.{name}"), "think", text(form.effort.trim())),
            (format!("provider.{name}"), "key_env", text(key_env)),
            (format!("provider.{name}"), "key_header", text(form.key_header.trim())),
            (format!("provider.{name}"), "websocket", "false".into()),
            (format!("provider.{name}"), "tier", text(form.tier.trim())),
            (format!("provider.{name}"), "live", text(if form.speech_mode == "open" { TRANSCRIBE } else { "" })),
            (format!("provider.{name}"), "transcribe", text(if form.speech_mode == "off" { "" } else { OPENAI })),
        ];
        if !matches!(form.speech_mode.as_str(), "off" | "key" | "open") {
            return Err(t("未知的语音模式", "Unknown speech mode").into());
        }
        if form.speech_mode != "off" && form.speech_model.trim().is_empty() {
            return Err(t("请填写语音转写模型；只用文字可选择关闭语音", "Enter a transcription model, or turn speech off to use typing").into());
        }
        if !matches!(form.effort.trim(), "" | "none" | "minimal" | "low" | "medium" | "high" | "xhigh" | "max") {
            return Err(t("未知的推理档位", "Unknown reasoning effort").into());
        }
        if let Some(n) = form.max_output_tokens { lines.push((format!("provider.{name}"), "max_output_tokens", n.to_string())); }
        if form.speech_mode != "off" {
            let speech_url = if form.speech_url.trim().is_empty() {
                if !matches!(endpoint, Endpoint::Responses | Endpoint::ChatCompletions) {
                    return Err(t("此协议需要单独填写语音转写地址", "Enter a separate speech transcription URL for this protocol").into());
                }
                url
            } else { form.speech_url.trim() };
            endpoint::validate_url(speech_url)?;
            // Only a held shortcut uses the realtime stream. A missing field from an older UI
            // keeps the existing model for the same speech endpoint; an explicit empty field
            // selects batch. Never inherit a streaming model across an endpoint change.
            let previous_speech = old.as_ref().and_then(|p| {
                let mut cfg = cfg.clone();
                cfg.provider = p.clone();
                cfg.provider.live.clear();
                cfg.transcriber().ok()
            }).filter(|t| t.url.trim_end_matches('/') == speech_url.trim_end_matches('/'));
            let streaming_model = if form.speech_mode == "key" {
                form.speech_streaming_model.as_deref().map(str::trim).unwrap_or_else(||
                    previous_speech.as_ref().map_or("", |t| t.streaming_model.as_str()))
            } else { "" };
            let speech_key_env = if !form.speech_key.trim().is_empty() {
                Key::from(&speech_env, &form.speech_key).map_err(|_| t(BAD_KEY.0, BAD_KEY.1).to_string())?;
                speech_env.as_str()
            } else if speech_url.trim_end_matches('/') == url.trim_end_matches('/') { key_env }
            else {
                let previous = previous_speech.as_ref();
                if !previous.is_some_and(|t| safe.get(&t.key_env).is_some_and(|k| !k.is_empty()) || cfg.key(&t.key_env).is_ok()) {
                    return Err(t("请填写独立语音服务的 API Key", "Enter the separate speech service's API key").into());
                }
                // Keep the existing credential name, including a local adapter's DPAPI key.
                let previous = previous.unwrap();
                lines.push(("transcribe.openai".into(), "key_env", text(&previous.key_env)));
                ""
            };
            lines.extend([
                ("transcribe.openai".into(), "url", text(speech_url)),
                ("transcribe.openai".into(), "model", text(form.speech_model.trim())),
                ("transcribe.openai".into(), "streaming_model", text(streaming_model)),
            ]);
            if !speech_key_env.is_empty() {
                lines.push(("transcribe.openai".into(), "key_env", text(speech_key_env)));
            }
        }
        let mut settings = read_text(&self.0.settings()).map_err(|_| t("无法读取设置文件", "Could not read settings").to_string())?;
        for (section, key, value) in lines { settings = with_line(&settings, &section, key, &value)?; }
        if form.max_output_tokens.is_none() {
            settings = without_line(&settings, &format!("provider.{name}"), "max_output_tokens")?;
        }
        Config::from_text(&settings)?;
        Ok((settings, key_env.to_string(), speech_env))
    }

    pub async fn test_custom(&self, mut form: CustomAccount, speech: bool) -> Result<Value, String> {
        if !speech {
            form.speech_mode = "off".into();
        }
        let safe = Safe::usual().ok_or_else(|| NO_HOME.to_string())?;
        let (settings, _, _) = self.custom_settings(&form, &safe)?;
        let cfg = Config::from_text(&settings)?.beside(&self.0.0);
        let (url, model, endpoint, header, key) = if speech {
            let to = cfg.transcriber()?;
            let input = if !form.speech_key.trim().is_empty() { &form.speech_key }
                else if to.key_env == cfg.provider.key_env && !form.key.trim().is_empty() { &form.key } else { "" };
            let key = if input.is_empty() { cfg.key(&to.key_env) } else { Key::from(&to.key_env, input) }.map_err(|_| t(BAD_KEY.0, BAD_KEY.1).to_string())?;
            (to.url, to.model, Endpoint::Responses, None, key)
        } else {
            let to = &cfg.provider;
            let key = if form.key.trim().is_empty() { cfg.key(&to.key_env) } else { Key::from(&to.key_env, &form.key) }.map_err(|_| t(BAD_KEY.0, BAD_KEY.1).to_string())?;
            (to.url.clone(), to.model.clone(), to.endpoint, to.key_header.clone(), key)
        };
        let request = client().map_err(|_| t(NO_LINE.0, NO_LINE.1).to_string())?.get(endpoint::at(&url, "models"));
        let response = endpoint.authorize(request, &key.bearer(), header.as_deref()).send().await.map_err(|_| t(NO_LINE.0, NO_LINE.1).to_string())?;
        if response.status() == StatusCode::UNAUTHORIZED {
            return Err(t(BAD_KEY.0, BAD_KEY.1).into());
        }
        if !response.status().is_success() {
            return Err(t("模型列表接口不可用；可保存设置后验证实际请求", "Model listing is unavailable; save settings to test inference separately").into());
        }
        let value: Value = response.json().await.map_err(|_| t("服务未返回 JSON 模型列表，请核对 API 地址", "The service did not return a JSON model list; check the API URL").to_string())?;
        let models = model_names(&value);
        if models.is_none() {
            return Err(t("未找到兼容的模型列表；可保存后验证实际请求", "No compatible model list found; inference can be tested after saving").into());
        }
        let models = models.unwrap();
        let listed = models.iter().any(|name| name.trim_start_matches("models/") == model.trim_start_matches("models/"));
        Ok(json!({"ok": true, "model_listed": listed, "models": models, "speech": speech}))
    }
}

fn model_names(value: &Value) -> Option<Vec<String>> {
    Some(value.get("data").or_else(|| value.get("models"))?.as_array()?.iter().filter_map(|model| model["id"].as_str().or_else(|| model["name"].as_str()).map(String::from)).collect())
}

const NO_HOME: &str = "USERPROFILE?";
const BAD_KEY: (&str, &str) = ("API Key 无效", "Invalid API key");
const NO_LINE: (&str, &str) = ("无法连接", "Can’t connect");

fn client() -> Result<reqwest::Client> {
    Ok(crate::proxy::client().redirect(reqwest::redirect::Policy::none()).timeout(Duration::from_secs(15)).build()?)
}

/// Asks for the list of models, which costs nothing.
async fn try_key(p: &Provider, key: &Key) -> Result<(), String> {
    let r = async { p.endpoint.authorize(client()?.get(p.at("models")), &key.bearer(), p.key_header.as_deref()).send().await.map_err(anyhow::Error::from) }.await;
    let r = r.map_err(|_| t(NO_LINE.0, NO_LINE.1))?;
    let status = r.status();
    judged(status, &r.text().await.unwrap_or_default())
}

fn judged(status: StatusCode, answer: &str) -> Result<(), String> {
    match status {
        s if s.is_success() => Ok(()),
        StatusCode::UNAUTHORIZED => Err(t(BAD_KEY.0, BAD_KEY.1).into()),
        StatusCode::FORBIDDEN if answer.contains("country") => Err(t("当前地区不可用", "Not available in your region").into()),
        // a key that may do some things and not others, such as asking for this list
        StatusCode::FORBIDDEN => Ok(()),
        _ => Err(t(NO_LINE.0, NO_LINE.1).into()),
    }
}

fn left(v: &Value) -> Option<String> {
    let all = v["balance_infos"].as_array()?;
    let one = |b: &Value| Some(format!("{}{}", if b["currency"] == "CNY" { "¥" } else { "$" }, b["total_balance"].as_str()?));
    let all: Vec<String> = all.iter().filter_map(one).collect();
    (!all.is_empty()).then(|| all.join("  "))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Language;

    struct CustomFixture { accounts: Accounts, safe: Safe }
    impl CustomFixture {
        fn new(name: &str) -> Self {
            let folder = std::env::temp_dir().join(format!("sayhand-custom-{name}-{}", std::process::id()));
            let accounts = Accounts(Home(folder.clone()));
            accounts.0.prepare().unwrap();
            Self { accounts, safe: Safe::at(folder.join("safe")) }
        }
        fn form() -> CustomAccount {
            CustomAccount { name: "fixture".into(), url: "https://example.test/v1".into(), model: "vision-fixture".into(), key: "unit-test-primary".into(), ..Default::default() }
        }
    }
    impl Drop for CustomFixture {
        fn drop(&mut self) { let _ = std::fs::remove_dir_all(&self.accounts.0.0); }
    }

    #[test]
    fn custom_account_saves_settings_and_seals_the_key() {
        let fixture = CustomFixture::new("save");
        fixture.accounts.save_custom_in(CustomFixture::form(), &fixture.safe).unwrap();
        let cfg = fixture.accounts.config();
        assert_eq!((cfg.provider.name.as_str(), cfg.provider.endpoint, cfg.provider.model.as_str()), ("fixture", Endpoint::ChatCompletions, "vision-fixture"));
        assert!(cfg.typing_only() && !cfg.provider.websocket);
        assert_eq!(fixture.safe.get(&cfg.provider.key_env).as_deref(), Some("unit-test-primary"));
        let settings = read_text(&fixture.accounts.0.settings()).unwrap();
        assert!(!settings.contains("unit-test-primary"));
        fixture.accounts.set("use", "deepseek").unwrap();
        fixture.accounts.reset().unwrap();
        let cfg = fixture.accounts.config();
        assert_eq!(custom(&cfg).unwrap().name, "fixture", "switching to an official service does not lose the custom profile");
        fixture.accounts.write(chosen("use", "custom", &cfg).unwrap()).unwrap();
        assert_eq!(fixture.accounts.config().provider.name, "fixture");
        fixture.accounts.reset().unwrap();
        assert_eq!(fixture.accounts.config().provider.name, "fixture", "reset keeps custom endpoint settings and credentials");
    }

    #[test]
    fn changing_a_service_url_cannot_silently_reuse_its_saved_key() {
        let fixture = CustomFixture::new("url");
        fixture.accounts.save_custom_in(CustomFixture::form(), &fixture.safe).unwrap();
        let before = read_text(&fixture.accounts.0.settings()).unwrap();
        let mut form = CustomFixture::form();
        form.key.clear();
        form.url = "https://other.example/v1".into();
        assert!(fixture.accounts.save_custom_in(form, &fixture.safe).is_err());
        assert_eq!(read_text(&fixture.accounts.0.settings()).unwrap(), before);
        let mut form = CustomFixture::form();
        form.key.clear();
        form.effort = "low".into();
        form.max_output_tokens = None;
        fixture.accounts.save_custom_in(form, &fixture.safe).unwrap();
        assert_eq!(fixture.accounts.config().provider.effort, "low");
        assert_eq!(fixture.accounts.config().provider.max_output_tokens, None, "clearing an optional limit removes the previous value");
    }

    #[test]
    fn custom_profiles_use_separate_credential_slots() {
        let fixture = CustomFixture::new("slots");
        fixture.accounts.save_custom_in(CustomFixture::form(), &fixture.safe).unwrap();
        let first = fixture.accounts.config().provider.key_env;
        let mut second = CustomFixture::form();
        second.name = "fixture-2".into();
        second.key = "unit-test-second".into();
        fixture.accounts.save_custom_in(second, &fixture.safe).unwrap();
        let second = fixture.accounts.config().provider.key_env;
        assert_ne!(first, second);
        assert_eq!(fixture.safe.get(&first).as_deref(), Some("unit-test-primary"));
        assert_eq!(fixture.safe.get(&second).as_deref(), Some("unit-test-second"));
    }

    #[test]
    fn rekeying_a_destination_and_case_edit_never_overwrite_another_slot() {
        let fixture = CustomFixture::new("destination-rotation");
        fixture.accounts.save_custom_in(CustomFixture::form(), &fixture.safe).unwrap();
        let first = fixture.accounts.config().provider.key_env;
        let mut form = CustomFixture::form();
        form.name = "FIXTURE".into();
        form.key.clear();
        fixture.accounts.save_custom_in(form, &fixture.safe).unwrap();
        assert_eq!(fixture.accounts.config().provider.name, "fixture");
        assert_eq!(fixture.accounts.config().provider.key_env, first);
        let mut form = CustomFixture::form();
        form.url = "https://new.example.test/v1".into();
        form.key = "synthetic-rotated-key".into();
        fixture.accounts.save_custom_in(form, &fixture.safe).unwrap();
        let second = fixture.accounts.config().provider.key_env;
        assert_ne!(first, second);
        assert_eq!(fixture.safe.get(&first).as_deref(), Some("unit-test-primary"));
        assert_eq!(fixture.safe.get(&second).as_deref(), Some("synthetic-rotated-key"));
    }

    #[test]
    fn gui_rekey_does_not_overwrite_an_inherited_official_slot() {
        let fixture = CustomFixture::new("legacy-slot-isolation");
        let p = "provider.fixture".to_string();
        fixture.accounts.write(vec![
            ("model".into(), "provider", text("fixture")),
            (p.clone(), "api", text("openai")),
            (p.clone(), "url", text("https://example.test/v1")),
            (p, "key_env", text("OPENAI_API_KEY")),
        ]).unwrap();
        fixture.safe.put("OPENAI_API_KEY", "synthetic-official-key").unwrap();
        let before = read_text(&fixture.accounts.0.settings()).unwrap();
        let mut form = CustomFixture::form();
        form.key.clear();
        assert!(fixture.accounts.save_custom_in(form, &fixture.safe).is_err());
        assert_eq!(read_text(&fixture.accounts.0.settings()).unwrap(), before);
        fixture.accounts.save_custom_in(CustomFixture::form(), &fixture.safe).unwrap();
        let current = fixture.accounts.config().provider.key_env;
        assert_ne!(current, "OPENAI_API_KEY");
        assert_eq!(fixture.safe.get("OPENAI_API_KEY").as_deref(), Some("synthetic-official-key"));
        assert_eq!(fixture.safe.get(&current).as_deref(), Some("unit-test-primary"));
    }

    /// This test uses the real local save/reload route, encrypts only synthetic credentials into a
    /// temporary Safe, and runs production Vision sender against a loopback-only fake provider.
    /// No desktop capture, real secrets, external endpoints, or model execution are involved.
    #[tokio::test]
    async fn saved_custom_profiles_drive_real_vision_requests_and_observed_tiers() {
        use crate::action::ACT;
        use crate::auth::Auth;
        use crate::config::Budget;
        use crate::ledger::Ledger;
        use crate::prompts::{Case, Prompts};
        use crate::vision::{Ask, ModelEv, Vision};
        use std::sync::{Arc, Mutex};

        let fixture = CustomFixture::new("saved-wire-roundtrip");
        let mut slots = Vec::new();
        // Keep a blank-tier case as well as requested tiers that differ from the mock's actual tier.
        for (name, protocol, effort, requested_tier, used_tier, fake_key) in [
            ("responses-profile", Endpoint::Responses, "high", "priority", "default", "synthetic-responses-key"),
            ("chat-profile", Endpoint::ChatCompletions, "xhigh", "flex", "default", "synthetic-chat-key"),
            ("defaults-profile", Endpoint::ChatCompletions, "", "", "default", "synthetic-defaults-key"),
        ] {
            let args = r#"{"steps":[{"do":"click","x":10,"y":20}]}"#;
            let response = match protocol {
                Endpoint::Responses => vec![
                    json!({"type":"response.output_item.added","item":{"type":"function_call","id":"f","call_id":"c","name":ACT}}),
                    json!({"type":"response.function_call_arguments.done","item_id":"f","arguments":args}),
                    json!({"type":"response.completed","response":{"id":"r","status":"completed","service_tier":used_tier,"usage":{"input_tokens":10,"output_tokens":2}}}),
                ],
                Endpoint::ChatCompletions => vec![
                    json!({"choices":[{"delta":{"tool_calls":[{"index":0,"id":"c","function":{"name":ACT,"arguments":args}}]},"finish_reason":"tool_calls"}],"service_tier":used_tier}),
                    json!({"choices":[],"usage":{"prompt_tokens":10,"completion_tokens":2}}),
                ],
                _ => unreachable!(),
            };
            let response: String = response.iter().map(|line| format!("data:{line}\n\n")).collect();
            let received = Arc::new(Mutex::new(Vec::<String>::new()));
            let captured = received.clone();
            let url = crate::chatgpt::tests::server(move |request| {
                captured.lock().unwrap().push(request.to_string());
                (200, response.clone())
            }).await;
            // This is the same JSON shape as the local WebView save-custom bridge.
            let form: CustomAccount = serde_json::from_value(json!({
                "name": name, "url": format!("{}gateway/v1", url), "endpoint": protocol.name(),
                "model": "gpt-6-synthetic", "key": fake_key, "effort": effort,
                "tier": requested_tier, "max_output_tokens": 2048, "speech_mode": "off",
            })).unwrap();
            fixture.accounts.save_custom_in(form, &fixture.safe).unwrap();
            let cfg = Config::load(&fixture.accounts.0.settings(), None, None).unwrap();
            let p = cfg.provider;
            assert_eq!(p.name, name);
            assert_eq!(p.endpoint, protocol);
            assert_eq!(p.effort, effort);
            assert_eq!(p.tier, requested_tier);
            assert_eq!(p.max_output_tokens, Some(2048));
            assert!(!p.websocket);
            assert_ne!(p.key_env, "OPENAI_API_KEY");
            let secret = fixture.safe.get(&p.key_env).unwrap();
            assert_eq!(secret, fake_key);
            let settings = read_text(&fixture.accounts.0.settings()).unwrap();
            assert!(!settings.contains(fake_key));
            let sealed = std::fs::read(fixture.accounts.0.0.join("safe").join(format!("{}.dat", p.key_env))).unwrap();
            assert!(!sealed.windows(fake_key.len()).any(|b| b == fake_key.as_bytes()));
            slots.push((name, p.key_env.clone(), fake_key));

            // Bypass system/environment proxies: this mock must never be reached via the network.
            let http = reqwest::Client::builder().no_proxy().redirect(reqwest::redirect::Policy::none())
                .timeout(Duration::from_secs(5)).build().unwrap();
            let ledger = Ledger::open(&fixture.accounts.0.0.join(format!("{name}.jsonl")), Budget::default(), p.price.clone()).unwrap();
            let hold = ledger.hold(&p.model, &p.tier, 1).unwrap();
            let vision = Vision { http, auth: Auth::Key(Key::from(&p.key_env, &secret).unwrap()), provider: p, quality: 85, prompts: Arc::<Prompts>::default(), case: Case::default(), line: None };
            let ask = Ask { frame: Some(Arc::new(crate::frame::tests::flat(64, 36, 9))), size: (64, 36), ..Ask::quick("Synthetic test only".into(), (false, false)) };
            let mut action = None;
            let mut ended = None;
            tokio::time::timeout(Duration::from_secs(10), vision.ask(ask, hold, |_, event| {
                match event {
                    ModelEv::Call { action: value, .. } => action = Some(value.describe()),
                    ModelEv::End { tier, tokens, .. } => ended = Some((tier, tokens)),
                    ModelEv::Failed(why) => panic!("synthetic provider failed: {why}"),
                    _ => {}
                }
            })).await.unwrap();
            assert_eq!(action.as_deref(), Some("click(10, 20)"));
            assert_eq!(ended, Some((used_tier.to_string(), 12)));
            let received = received.lock().unwrap();
            assert_eq!(received.len(), 1);
            let (head, body) = received[0].split_once("\r\n\r\n").unwrap();
            let head = head.to_ascii_lowercase();
            let wire: Value = serde_json::from_str(body).unwrap();
            let route = if protocol == Endpoint::Responses { "responses" } else { "chat/completions" };
            assert!(head.starts_with(&format!("post /gateway/v1/{route} ")));
            assert!(head.contains(&format!("authorization: bearer {fake_key}")));
            assert_eq!(wire["model"], "gpt-6-synthetic");
            assert_eq!(wire["stream"], true);
            assert_eq!(wire.get("service_tier").and_then(Value::as_str), if requested_tier.is_empty() { None } else { Some(requested_tier) });
            if protocol == Endpoint::Responses {
                assert_eq!(wire["reasoning"]["effort"], effort);
                assert_eq!(wire["max_output_tokens"], 2048);
                assert_eq!(wire["store"], false);
                assert!(wire["input"][0]["content"].as_array().unwrap().iter().any(|p| p["type"] == "input_image"));
            } else {
                assert_eq!(wire.get("reasoning_effort").and_then(Value::as_str), if effort.is_empty() { None } else { Some(effort) });
                assert_eq!(wire["max_completion_tokens"], 2048);
                assert!(wire["messages"].as_array().unwrap().iter().any(|m| m["content"].as_array().is_some_and(|parts| parts.iter().any(|p| p["type"] == "image_url"))));
            }
        }
        let cfg = Config::load(&fixture.accounts.0.settings(), None, None).unwrap();
        for (name, slot, fake_key) in &slots {
            assert_eq!(cfg.named(name).unwrap().key_env, *slot);
            assert_eq!(fixture.safe.get(slot).as_deref(), Some(*fake_key));
        }
        let unique: std::collections::BTreeSet<_> = slots.iter().map(|(_, key, _)| key).collect();
        assert_eq!(unique.len(), slots.len());
    }

    #[test]
    fn push_to_talk_streaming_model_roundtrips_and_legacy_edits_keep_it() {
        let fixture = CustomFixture::new("streaming-settings");
        let mut form = CustomFixture::form();
        form.speech_mode = "key".into();
        form.speech_model = "local-batch".into();
        form.speech_streaming_model = Some("  local-streaming-asr  ".into());
        form.speech_url = "http://127.0.0.1:18769/v1".into();
        form.speech_key = "synthetic-asr-key".into();
        fixture.accounts.save_custom_in(form, &fixture.safe).unwrap();
        let cfg = Config::load(&fixture.accounts.0.settings(), None, None).unwrap();
        assert!(cfg.whole() && !cfg.typing_only() && !cfg.handsfree());
        let speech = cfg.transcriber().unwrap();
        assert_eq!(speech.streaming_model, "local-streaming-asr");
        assert_eq!(speech.model, "local-batch");
        assert_eq!(fixture.safe.get(&speech.key_env).as_deref(), Some("synthetic-asr-key"));

        // Older forms omit the optional field; editing unrelated settings must not clear it.
        let mut legacy: CustomAccount = serde_json::from_value(json!({
            "name":"fixture", "url":"https://example.test/v1", "model":"edited-vision",
            "speech_mode":"key", "speech_model":"local-batch",
            "speech_url":"http://127.0.0.1:18769/v1"
        })).unwrap();
        assert!(legacy.speech_streaming_model.is_none());
        fixture.accounts.save_custom_in(legacy, &fixture.safe).unwrap();
        assert_eq!(fixture.accounts.config().transcriber().unwrap().streaming_model, "local-streaming-asr");

        // Explicitly blank selects batch. No ASR service connection is made by saving.
        legacy = CustomFixture::form();
        legacy.key.clear();
        legacy.speech_mode = "key".into();
        legacy.speech_model = "local-batch".into();
        legacy.speech_streaming_model = Some("".into());
        legacy.speech_url = "http://127.0.0.1:18769/v1".into();
        fixture.accounts.save_custom_in(legacy, &fixture.safe).unwrap();
        assert!(fixture.accounts.config().transcriber().unwrap().streaming_model.is_empty());
    }

    #[test]
    fn streaming_settings_never_enable_streaming_in_off_or_handsfree_modes() {
        let fixture = CustomFixture::new("streaming-mode-gating");
        let speech_form = |mode: &str| {
            let mut form = CustomFixture::form();
            form.speech_mode = mode.into();
            form.speech_model = "batch-model".into();
            form.speech_streaming_model = Some("streaming-model".into());
            form.speech_url = "http://127.0.0.1:18769/v1".into();
            form.speech_key = "synthetic-asr-key".into();
            form
        };
        fixture.accounts.save_custom_in(speech_form("key"), &fixture.safe).unwrap();
        assert_eq!(fixture.accounts.config().transcriber().unwrap().streaming_model, "streaming-model");
        // The separate quick mode toggle also must not start realtime ASR.
        let cfg = fixture.accounts.config();
        fixture.accounts.write(talk(true, &cfg)).unwrap();
        let cfg = fixture.accounts.config();
        assert!(cfg.handsfree());
        assert!(cfg.transcriber().unwrap().streaming_model.is_empty());
        fixture.accounts.write(talk(false, &cfg)).unwrap();
        assert_eq!(fixture.accounts.config().transcriber().unwrap().streaming_model, "streaming-model");
        fixture.accounts.save_custom_in(speech_form("off"), &fixture.safe).unwrap();
        assert!(fixture.accounts.config().typing_only());
        assert!(fixture.accounts.config().transcriber().is_err());
        fixture.accounts.save_custom_in(speech_form("open"), &fixture.safe).unwrap();
        assert!(fixture.accounts.config().handsfree());
        assert!(fixture.accounts.config().transcriber().unwrap().streaming_model.is_empty());
    }

    #[test]
    fn missing_streaming_field_defaults_new_profiles_to_batch_and_cannot_inherit_across_urls() {
        let fixture = CustomFixture::new("streaming-default-compat");
        let mut form = CustomFixture::form();
        form.speech_mode = "key".into();
        form.speech_model = "batch".into();
        form.speech_url = "http://127.0.0.1:18769/v1".into();
        form.speech_key = "synthetic-speech-key".into();
        fixture.accounts.save_custom_in(form, &fixture.safe).unwrap();
        assert!(fixture.accounts.config().transcriber().unwrap().streaming_model.is_empty());
        let mut form = CustomFixture::form();
        form.speech_mode = "key".into();
        form.speech_model = "batch".into();
        form.speech_streaming_model = Some("old-stream".into());
        form.speech_url = "http://127.0.0.1:18769/v1".into();
        form.speech_key = "synthetic-speech-key".into();
        fixture.accounts.save_custom_in(form, &fixture.safe).unwrap();
        let mut form = CustomFixture::form();
        form.speech_mode = "key".into();
        form.speech_model = "new-batch".into();
        form.speech_url = "http://127.0.0.1:18770/v1".into();
        form.speech_key = "synthetic-new-speech-key".into();
        fixture.accounts.save_custom_in(form, &fixture.safe).unwrap();
        assert!(fixture.accounts.config().transcriber().unwrap().streaming_model.is_empty());
    }

    #[test]
    fn local_handsfree_retains_independent_speech_credentials() {
        let fixture = CustomFixture::new("speech");
        let mut form = CustomFixture::form();
        form.speech_mode = "open".into();
        form.speech_model = "sensevoice-int8-zh-en".into();
        form.speech_url = "http://127.0.0.1:18768/v1".into();
        form.speech_key = "unit-test-speech".into();
        fixture.accounts.save_custom_in(form, &fixture.safe).unwrap();
        let cfg = fixture.accounts.config();
        assert!(cfg.handsfree() && cfg.duplex().is_none());
        let speech = cfg.transcriber().unwrap();
        assert_eq!(speech.model, "sensevoice-int8-zh-en");
        assert!(speech.streaming_model.is_empty());
        assert_ne!(speech.key_env, cfg.provider.key_env);
        let mut edit = CustomFixture::form();
        edit.key.clear();
        edit.speech_mode = "open".into();
        edit.speech_model = speech.model;
        edit.speech_url = speech.url;
        fixture.accounts.save_custom_in(edit, &fixture.safe).unwrap();
        assert_eq!(fixture.accounts.config().transcriber().unwrap().key_env, speech.key_env);
        assert_eq!(talk(true, &fixture.accounts.config())[0].2, text(TRANSCRIBE));
    }

    #[test]
    fn invalid_custom_input_does_not_replace_the_settings() {
        let fixture = CustomFixture::new("invalid");
        let before = read_text(&fixture.accounts.0.settings()).unwrap();
        for name in ["openai", "a/b", "a.b", ""] {
            let mut form = CustomFixture::form(); form.name = name.into();
            assert!(fixture.accounts.save_custom_in(form, &fixture.safe).is_err());
        }
        let mut form = CustomFixture::form(); form.max_output_tokens = Some(0);
        assert!(fixture.accounts.save_custom_in(form, &fixture.safe).is_err());
        let mut form = CustomFixture::form(); form.speech_mode = "open".into();
        assert!(fixture.accounts.save_custom_in(form, &fixture.safe).is_err());
        assert_eq!(read_text(&fixture.accounts.0.settings()).unwrap(), before);
    }

    #[test]
    fn native_and_openai_model_lists_are_understood_without_html_false_positives() {
        assert_eq!(model_names(&json!({"data": [{"id": "vision"}]})), Some(vec!["vision".into()]));
        assert_eq!(model_names(&json!({"models": [{"name": "models/gemini"}]})), Some(vec!["models/gemini".into()]));
        assert!(model_names(&json!({"html": "<html>login</html>"})).is_none());
    }

    #[tokio::test]
    async fn custom_connection_test_reads_models_without_saving_or_inference() {
        let fixture = CustomFixture::new("check");
        let url = crate::chatgpt::tests::server(|request| {
            assert!(request.starts_with("GET /models "));
            (200, json!({"data": [{"id": "vision-fixture"}]}).to_string())
        }).await;
        let before = read_text(&fixture.accounts.0.settings()).unwrap();
        let mut form = CustomFixture::form(); form.url = url;
        let result = fixture.accounts.test_custom(form, false).await.unwrap();
        assert!(result["ok"] == true && result["model_listed"] == true);
        assert_eq!(read_text(&fixture.accounts.0.settings()).unwrap(), before);
        let url = crate::chatgpt::tests::server(|_| (200, "<html>not an API</html>".into())).await;
        let mut form = CustomFixture::form(); form.url = url;
        assert!(fixture.accounts.test_custom(form, false).await.is_err());
    }

    fn after(lines: Lines) -> Config {
        let folder = std::env::temp_dir().join(format!("sayhand-accounts-{}", std::process::id()));
        let a = Accounts(Home(folder.clone()));
        a.0.prepare().unwrap();
        a.write(lines).unwrap();
        let cfg = Config::load(&a.0.settings(), None, None).unwrap();
        std::fs::remove_dir_all(folder).unwrap();
        cfg
    }

    #[test]
    fn what_is_pressed_ends_up_in_the_settings() {
        let new = Config::delivered();
        let press = |all: &[(&str, &str)]| after(all.iter().flat_map(|(id, value)| chosen(id, value, &new).unwrap()).collect());
        let c = press(&[("use", "deepseek"), ("pointer", "slow"), ("lang", "en"), ("mic", "麦克风 (USB \"A\")"), ("key", "ctrl+alt")]);
        assert_eq!((c.provider.api, c.mouse.speed, c.app.language, c.lang()), (Api::DeepSeek, Speed::Slow, Language::En, Lang::En));
        assert_eq!((c.audio.microphone.as_str(), c.hotkeys.talk.as_str()), ("麦克风 (USB \"A\")", "ctrl+alt"));
        assert_eq!([press(&[]), press(&[("speed", "normal")]), press(&[("speed", "fast")])].map(|c| c.provider.tier), [FAST, STANDARD, FAST]);
        assert_eq!(needs(&after(use_it(Who::Plan)).provider), Who::Plan);
        let c = press(&[("voice", "deepseek")]);
        assert_eq!((c.provider.live.as_str(), c.provider.transcribe.as_str()), ("", "deepseek"));
        // how the user talks is the same with every model
        for who in [OPENAI, DEEPSEEK] {
            let live = |c: Config| c.named(who).unwrap().live;
            assert!(live(press(&[])).is_empty() && !live(press(&[("mode", "open")])).is_empty(), "{who}");
            assert!(live(after([chosen("mode", "open", &new).unwrap(), chosen("mode", "key", &new).unwrap()].concat())).is_empty());
        }
        let c = press(&[("mode", "open"), ("voice", "api")]);
        assert_eq!((c.provider.live.as_str(), c.provider.transcribe.as_str()), (GPT_LIVE, OPENAI));
        for (id, value) in [("voice", "plan"), ("speed", "\"\nkey = 1"), ("log.dir", "x"), ("lang", "fr"), ("key", "a"), ("key", "ctrl"), ("mode", "")] {
            assert!(chosen(id, value, &new).is_none(), "{id} {value}");
        }
    }

    #[test]
    fn the_page_gets_everything_it_shows() {
        let folder = std::env::temp_dir().join(format!("sayhand-page-{}", std::process::id()));
        let a = Accounts(Home(folder.clone()));
        a.0.prepare().unwrap();
        let mics = ["麦克风阵列 (Realtek)", "耳机"].map(String::from);
        let rows = |s: &Value| s["rows"].as_array().unwrap().iter().map(|r| r["id"].as_str().unwrap().to_string()).collect::<Vec<_>>();
        let s = a.state(&mics);
        assert_eq!((rows(&s), &s["talk"]["mode"], &s["talk"]["name"]), (vec!["use".into(), "speed".into(), "pointer".into()], &json!("key"), &json!("F8")));
        a.set("mic", "realtek").unwrap();
        a.set("use", "deepseek").unwrap();
        a.set("mode", "open").unwrap();
        let s = a.state(&mics);
        assert_eq!((rows(&s).len(), &s["talk"]["mode"], &s["talk"]["mic"], &s["use"]), (2, &json!("open"), &json!(mics[0]), &json!("deepseek")), "DeepSeek has one speed");
        // as it was delivered, but for who is used and the language
        a.set("lang", "en").unwrap();
        a.set("pointer", "slow").unwrap();
        a.reset().unwrap();
        let s = a.state(&mics);
        assert_eq!((&s["use"], &s["lang"], &s["talk"]["mode"], &s["talk"]["mic"], &s["rows"][1]["value"]), (&json!("deepseek"), &json!("en"), &json!("key"), &json!(""), &json!("fast")));
        assert!(a.set("nothing", "x").is_err());
        std::fs::remove_dir_all(folder).unwrap();
    }

    #[test]
    fn the_plan_is_heard_by_whoever_there_is() {
        let plan = || Provider { auth: AuthMode::Chatgpt, live: GPT_LIVE.into(), ..Default::default() };
        for (has, live, by) in [
            (Has { plan: true, api: true, deepseek: true }, true, OPENAI),
            (Has { plan: true, api: false, deepseek: true }, false, DEEPSEEK),
            (Has { plan: true, ..Default::default() }, false, OPENAI),
        ] {
            let mut p = plan();
            fit_to(&mut p, has);
            assert_eq!((!p.live.is_empty(), p.transcribe.as_str()), (live, by), "{has:?}");
        }
        // whoever has chosen DeepSeek keeps it, and with a key of one's own nothing is changed
        let mut p = Provider { live: String::new(), transcribe: DEEPSEEK.into(), ..plan() };
        assert_eq!(voice(&p, Has { plan: true, api: true, deepseek: true }), Some(Who::DeepSeek));
        p.auth = AuthMode::ApiKey;
        p.live = "x".into();
        fit_to(&mut p, Has::default());
        assert_eq!(p.live, "x");
    }

    #[test]
    fn another_account_takes_over() {
        let all = Has { deepseek: true, plan: true, api: true };
        assert_eq!(instead(Who::Plan, Has { plan: false, ..all }), Some(Who::Api));
        assert_eq!(instead(Who::DeepSeek, Has { deepseek: true, ..Default::default() }), None);
        assert_eq!(instead(Who::Api, Has { deepseek: true, ..Default::default() }), Some(Who::DeepSeek));
    }

    #[test]
    fn answers_are_understood() {
        assert!(judged(StatusCode::OK, "").is_ok() && judged(StatusCode::FORBIDDEN, "missing scopes").is_ok());
        assert_eq!(judged(StatusCode::UNAUTHORIZED, "").unwrap_err(), "API Key 无效");
        assert_eq!(judged(StatusCode::FORBIDDEN, "unsupported_country_region_territory").unwrap_err(), "当前地区不可用");
        assert_eq!(judged(StatusCode::BAD_GATEWAY, "").unwrap_err(), "无法连接");
        let v = json!({"is_available": true, "balance_infos": [{"currency": "CNY", "total_balance": "23.60"}]});
        assert_eq!(left(&v).as_deref(), Some("¥23.60"));
        assert_eq!(left(&json!({"error": 1})), None);
    }
}

#[cfg(test)]
mod credential_slot_tests {
    use crate::config::custom_key_env;
    #[test]
    fn new_provider_url_rotates_slot_while_case_and_trailing_slash_do_not() {
        let first = custom_key_env("Alpha", "https://example.test/v1");
        assert_eq!(first, custom_key_env("alpha", "https://example.test/v1/"));
        assert_ne!(first, custom_key_env("beta", "https://example.test/v1"));
        assert_ne!(first, custom_key_env("alpha", "https://other.example.test/v1"));
        assert_ne!(first, "OPENAI_API_KEY");
    }
}
