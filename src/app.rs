//! The program with its interface: the icon beside the clock, the ball at the top of the screen and the settings window live as long as the
//! program does. What does the work comes and goes behind them: it starts anew whenever something was changed that it has to know from the
//! beginning, so the user never has to restart anything.
use crate::accounts::{self, Accounts};
use crate::agent::Ev;
use crate::ball::{Ball, Engine, Wish};
use crate::config::Config;
use crate::console_input::Typed;
use crate::input_hook::GuardEv;
use crate::overlay::{Press, StopButton};
use crate::prompts::{Home, read_text};
use crate::trouble::{Cure, Trouble};
use crate::ui::{Face, Front, t};
use crate::{settings_window, tray, ui};
mod execution_mode;
pub(crate) use execution_mode::request_from_message as execution_mode_request;
use anyhow::{Context, Result};
use futures_util::FutureExt;
use std::panic::AssertUnwindSafe;
use std::sync::atomic::{AtomicBool, AtomicIsize, AtomicU64, AtomicU8, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel};
use windows::Win32::Foundation::{ERROR_ALREADY_EXISTS, GetLastError};
use windows::Win32::System::Threading::CreateMutexW;
use windows::core::w;

/// So long the work gets to let go of everything.
const LETS_GO: Duration = Duration::from_secs(10);
/// So often the settings file is looked at: the user, or their AI, may have changed it.
const REREAD: Duration = Duration::from_millis(800);

enum Order {
    /// Something was changed. `now`: it cannot wait until the task is done.
    Changed { now: bool },
    ExecutionChanged,
    Wish(Wish),
    Quit,
}

/// How the user is heard.
#[derive(Clone, Debug, PartialEq)]
pub enum Heard {
    Always,
    /// While this key is held.
    Key(String),
    Typing,
}

/// Whether the user has switched the listening off. It outlives the work, which knows more about it, but may be gone before it can say so.
#[derive(Default)]
struct Switch(AtomicBool);

impl Switch {
    /// Pressed just now, before anything has come of it.
    fn turn(&self, off: bool) {
        self.0.store(off, Ordering::Relaxed);
    }

    /// Only what is new counts: what the work said before the press may arrive after it.
    fn told(&self, old: &Face, new: &Face) {
        if old.off != new.off {
            self.turn(new.off);
        }
    }

    /// What the work begins with.
    fn args(&self) -> Vec<String> {
        let mut all = Vec::new();
        if !self.0.load(Ordering::Relaxed) {
            all.push("--start".into());
        }
        all
    }
}

pub struct App {
    pub ball: Ball,
    /// Shared by the ball, which knows where its buttons are, and the mouse hook.
    pub buttons: StopButton,
    folder: std::path::PathBuf,
    orders: UnboundedSender<Order>,
    /// Into the work, while there is one.
    work: Mutex<Option<UnboundedSender<Ev>>>,
    mode: Mutex<execution_mode::Mode>,
    early_local_test: bool,
    ptt_binding: AtomicU8,
    face: Mutex<Face>,
    /// The first account was connected just now, so the user is told how to begin, once the settings window is gone.
    fresh: AtomicBool,
    /// The settings file as it was when the work began.
    read: Mutex<String>,
    /// The window leads the user through the first steps. Nothing works until they are done with it.
    guiding: AtomicBool,
    /// The user does not want to see the ball while nothing goes on.
    hidden: AtomicBool,
    /// Nobody is to be listened to. The work begins anew with every change of the settings, and the microphone must not open with it.
    off: Switch,
    heard: Mutex<Heard>,
    tray: AtomicIsize,
    pub runtime: tokio::runtime::Handle,
}

impl App {
    pub fn accounts(&self) -> Accounts {
        Accounts(Home(self.folder.clone()))
    }

    /// Nothing listens and nothing works.
    pub fn paused(&self) -> bool {
        !self.running() || !self.face.lock().unwrap().open
    }

    pub fn running(&self) -> bool {
        self.work.lock().unwrap().is_some()
    }

    pub fn status(&self) -> serde_json::Value {
        let running = self.running();
        let face = self.face.lock().unwrap();
        let mode = self.mode.lock().unwrap();
        serde_json::json!({
            "running": running, "paused": !running || !face.open,
            "hidden": self.hidden(), "listening": face.mic, "offline": face.lost,
            "execution_mode": if mode.active() { "execute" } else { "demo" },
            "execution_requested": if mode.requested() { "execute" } else { "demo" },
            "execution_pending": mode.pending(),
            "early_local_test": self.early_local_test,
            "ime_ptt_binding": match self.ptt_binding.load(Ordering::Acquire) { 0=>"off", 2=>"bound", 3=>"conflict", _=>"waiting" },
            "ime_ptt_last": crate::ime_ptt::last_diagnostic(),
        })
    }

    /// The local settings window is the only way to arm GUI input for this process.
    pub fn set_execution_mode(&self, execute: bool) -> bool {
        if self.guiding() { return false; }
        let mut mode = self.mode.lock().unwrap();
        let changed = mode.request(execute);
        let accepted = mode.requested() == execute;
        drop(mode);
        if !changed { return accepted; }
        crate::ime_ptt::cancel_active();
        // New input permissions are issued only after the previous session fully exits.
        self.guard(GuardEv::Halt);
        self.hide(false);
        let _ = self.orders.send(Order::ExecutionChanged);
        true
    }

    /// Opening a dedicated draft is a user action, not an instruction to the agent.
    pub fn open_draft(&self) {
        if crate::ime_ptt::active() { return; }
        if self.guiding() || !self.running() || !self.mode.lock().unwrap().accepting() { return; }
        if crate::type_box::persistent_open() {
            self.ball.draft();
            return;
        }
        if self.busy() { self.ball.told(Front::Note(t("请先停止当前任务", "Stop the current task first").into())); return; }
        // Do not let continuous listening dispatch speech while the user is drafting.
        let listening = { let f = self.face.lock().unwrap(); f.listens() || f.mic };
        if listening { self.pause(true); }
        self.hide(false);
        self.ball.draft();
    }

    pub fn ptt_binding(&self, status:u8) { self.ptt_binding.store(status,Ordering::Release); }

    pub fn open_ptt_draft(&self, session: Arc<crate::ime_ptt::Session>) -> bool {
        if self.ptt_binding.load(Ordering::Acquire)!=2 || self.guiding() || !self.running() || crate::type_box::is_open() { return false; }
        let mode = self.mode.lock().unwrap();
        if !mode.accepting() { return false; }
        session.bind_runner(mode.permit());
        drop(mode);
        let idle = { let f = self.face.lock().unwrap(); !f.mic && !f.hears && !f.listens() && f.question.is_none() && !f.bar.as_ref().is_some_and(|b| b.stop) };
        if !idle { return false; }
        self.hide(false);
        self.ball.ptt_draft(session)
    }

    pub fn execution_permit(&self) -> Arc<AtomicBool> { self.mode.lock().unwrap().permit() }

    pub fn hidden(&self) -> bool {
        self.hidden.load(Ordering::Relaxed)
    }

    /// Only the ball: everything else goes on as before.
    pub fn hide(&self, yes: bool) {
        self.hidden.store(yes, Ordering::Relaxed);
        self.ball.hide(yes);
    }

    /// The user sends the ball away. Nobody is listened to by something they cannot see, so that comes to an end first.
    pub fn dismiss(&self) {
        if self.busy() {
            return;
        }
        let (always, held) = {
            let f = self.face.lock().unwrap();
            (f.listens(), f.mic)
        };
        // first this, and it goes without a word
        self.hide(true);
        if always {
            self.pause(true);
        } else if held {
            self.send(Ev::Guard(GuardEv::Halt));
        }
    }

    /// The language that is set, for everything the user reads from now on.
    pub fn speak(&self) {
        ui::speak(self.accounts().lang());
    }

    /// A task is going on. Then the ball is there, whatever the user has chosen.
    pub fn busy(&self) -> bool {
        let f = self.face.lock().unwrap();
        f.question.is_some() || f.bar.as_ref().is_some_and(|b| b.stop)
    }

    pub fn tray_is(&self, window: isize) {
        self.tray.store(window, Ordering::Relaxed);
    }

    fn refresh_tray(&self) {
        match self.tray.load(Ordering::Relaxed) {
            0 => {}
            h => tray::refresh(h),
        }
    }

    /// What the agent says about itself.
    fn told(&self, f: Front) {
        if let Front::Face(new) = &f {
            let old = std::mem::replace(&mut *self.face.lock().unwrap(), new.clone());
            self.off.told(&old, new);
            if old.open != new.open {
                self.refresh_tray();
            }
        }
        self.ball.told(f);
    }

    fn send(&self, ev: Ev) {
        if let Some(tx) = &*self.work.lock().unwrap() {
            let _ = tx.send(ev);
        }
    }

    /// What the mouse and keyboard hook has found out.
    pub fn guard(&self, g: GuardEv) {
        if !self.mode.lock().unwrap().accepting() && !matches!(g, GuardEv::Stop | GuardEv::Halt | GuardEv::Takeover(..) | GuardEv::Session(false)) { return; }
        if (crate::type_box::persistent_open() || crate::ime_ptt::active()) && matches!(g, GuardEv::Talk(_) | GuardEv::Toggle | GuardEv::Session(true) | GuardEv::Front(Press::Mic)) { return; }
        let listens = self.face.lock().unwrap().listens();
        let halt = g == GuardEv::Halt;
        if halt || (crate::ime_ptt::active() && g == GuardEv::Stop) {
            crate::ime_ptt::cancel_active();
            // to be seen before anything has come of it
            self.ball.pressed(Press::Stop);
        }
        if let GuardEv::Front(p) = g {
            self.ball.pressed(p);
        }
        self.send(Ev::Guard(g));
        // whoever stops it while it listens all the time does not want to be heard either
        if halt && listens {
            self.pause(true);
        }
    }

    pub fn pause(&self, yes: bool) {
        if !yes && crate::ime_ptt::active() { return; }
        self.off.turn(yes);
        self.send(Ev::Guard(GuardEv::Session(!yes)));
    }

    /// The work has begun.
    pub fn up(&self, tx: UnboundedSender<Ev>, heard: Heard, execute: bool, generation: Arc<AtomicU64>) {
        *self.heard.lock().unwrap() = heard;
        *self.work.lock().unwrap() = Some(tx);
        self.mode.lock().unwrap().up(execute, generation);
        self.greet();
        self.refresh_tray();
    }

    /// Say how to begin, if that is new to the user and they are looking.
    pub fn greet(&self) {
        if settings_window::is_open() || !self.running() || !self.fresh.swap(false, Ordering::Relaxed) {
            return;
        }
        match &*self.heard.lock().unwrap() {
            Heard::Always => {}
            Heard::Key(k) => self.ball.hint(&t(format!("按住 {k} 说话"), format!("Hold {k} and talk"))),
            Heard::Typing => self.ball.hint(t("点按输入", "Click to type")),
        }
    }

    fn down(&self) {
        self.mode.lock().unwrap().down();
        *self.work.lock().unwrap() = None;
        *self.face.lock().unwrap() = Face::default();
        self.buttons.set_all(vec![]);
        self.refresh_tray();
    }

    /// `page`: which one of the window; "": the first.
    pub fn settings(self: &Arc<Self>, page: &'static str) {
        settings_window::open(self.clone(), page);
    }

    pub fn guiding(&self) -> bool {
        self.guiding.load(Ordering::Relaxed)
    }

    /// The first steps are done, or the user has closed the window: from now on the program works with what there is. `from`: the ball comes
    /// out of the window, see `Ball::from`.
    pub fn guided(&self, from: Option<((f32, f32), f32)>) {
        if !self.guiding.swap(false, Ordering::Relaxed) {
            return;
        }
        if let Some((mid, side)) = from {
            // they have just read how to talk
            self.fresh.store(false, Ordering::Relaxed);
            self.ball.from(mid, side);
        }
        self.changed(true);
    }

    /// The settings are different from now on.
    pub fn changed(&self, now: bool) {
        self.ptt_binding(1);
        if crate::ime_ptt::active() { crate::ime_ptt::cancel_active(); self.ball.pressed(Press::Stop); }
        self.refresh_tray();
        self.accounts().apply_proxy();
        let _ = self.orders.send(Order::Changed { now });
    }

    pub fn first_account(&self) {
        self.fresh.store(true, Ordering::Relaxed);
    }

    pub fn quit(&self) {
        crate::ime_ptt::cancel_active();
        let _ = self.orders.send(Order::Quit);
    }

    fn wish(self: &Arc<Self>, w: Wish) {
        match w {
            Wish::Line(l) if !crate::ime_ptt::active() && self.mode.lock().unwrap().accepting() => self.send(Ev::Typed(Typed::Line(l))),
            Wish::Line(_) => {},
            Wish::PttLine(l, session) => {
                let idle = !self.busy();
                // Keep the selected runner locked through the synchronous send;
                // do not send a stale draft to a new mode/runner after restart.
                // Read the face before taking mode (settings uses face -> mode).
                let mode = self.mode.lock().unwrap();
                if idle && mode.accepting() && session.belongs_to(&mode.permit()) && self.running() && session.commit() {
                    self.send(Ev::Typed(Typed::Line(l)));
                    crate::ime_ptt::record_diagnostic(t("文字已提交至当前会话", "Text submitted to current session").into());
                    self.ball.told(Front::Note(t("已提交","Submitted").into()));
                } else {
                    session.cancel();
                    crate::ime_ptt::record_diagnostic(t("会话已切换或忙碌，未提交", "Session changed or busy; not submitted").into());
                    self.ball.told(Front::Note(t("语音草稿已取消","Voice draft canceled").into()));
                }
            }
            Wish::Press(Press::Menu) => self.menu(),
            Wish::Mend(x) => match x.cure() {
                Some(Cure::Settings) => self.settings(self.accounts().page_about(x)),
                Some(Cure::Web(what)) => settings_window::show(what),
                _ => self.send(Ev::Guard(GuardEv::Again)),
            },
            Wish::Press(Press::Mend) => self.pause(false),
            Wish::Press(Press::Hide) => self.dismiss(),
            Wish::Press(_) => {}
        }
    }
}

impl App {
    /// The menu of the ball. It needs a window that can take the focus, and that is the one of the icon.
    fn menu(&self) {
        match self.tray.load(Ordering::Relaxed) {
            0 => {}
            h => tray::menu_of_the_ball(h),
        }
    }
}

enum End {
    Quit,
    Again,
    Failed(String),
}

/// One stretch of work, until it fails, something was changed, or the user leaves.
async fn work(app: &Arc<App>, orders: &mut UnboundedReceiver<Order>) -> End {
    let made = || -> Result<_> {
        let home = Home(app.folder.clone());
        *app.read.lock().unwrap() = read_text(&home.settings())?;
        let mut cfg = Config::load(&home.settings(), None, None)?.beside(&home.0);
        accounts::fit(&mut cfg);
        ui::speak(cfg.lang());
        home.prepare_for(&cfg.provider.name, cfg.provider.api)?;
        let prompts = home.prompts(&cfg.provider.name, cfg.provider.api)?;
        Ok((cfg, prompts))
    };
    let (cfg, prompts) = match made() {
        Ok(x) => x,
        Err(e) => return End::Failed(format!("{e:#}")),
    };
    let (execute, mut args) = app.mode.lock().unwrap().begin(app.off.args());
    if app.early_local_test { args.rest.push("--early-local-test".into()); }
    let run = AssertUnwindSafe(crate::run(cfg, prompts, args, Some(app.clone()))).catch_unwind();
    tokio::pin!(run);
    let (mut again, mut at_once, mut tick) = (false, false, tokio::time::interval(Duration::from_millis(300)));
    let end = loop {
        tokio::select! {
            r = &mut run => return match r {
                _ if again => End::Again,
                Ok(Ok(())) => End::Failed(t("已停止", "Stopped").into()),
                Ok(Err(e)) => End::Failed(format!("{e:#}")),
                Err(_) => End::Failed(t("程序内部错误", "Internal error").into()),
            },
            o = orders.recv() => match o {
                None | Some(Order::Quit) => break End::Quit,
                Some(Order::Changed { now }) => {
                    (again, at_once) = (true, at_once | now);
                    tick.reset();
                }
                Some(Order::ExecutionChanged) if app.mode.lock().unwrap().requested() != execute => break End::Again,
                Some(Order::ExecutionChanged) => {},
                Some(Order::Wish(w)) => app.wish(w),
            },
            _ = tick.tick(), if again && (at_once || !app.busy()) => break End::Again,
        }
    };
    // before it is up there is nothing yet that has to be let go
    if app.running() {
        app.mode.lock().unwrap().revoke();
        app.send(Ev::Leave);
        if tokio::time::timeout(LETS_GO, &mut run).await.is_err() {
            app.ball.told(Front::Note(t("正在等待上一会话安全结束", "Waiting for the previous session to stop safely").into()));
            let _ = (&mut run).await;
        }
    }
    end
}

/// Whether the file has been changed by somebody else, and they are done with it: it is the same twice in a row.
fn rewritten(known: &mut String, last: &mut String, now: String) -> bool {
    let done = now == *last && now != *known;
    if done {
        known.clone_from(&now);
    }
    *last = now;
    done
}

/// Whatever is written into the settings file counts without a restart.
async fn reread(app: Arc<App>) {
    let (file, mut last, mut tick) = (Home(app.folder.clone()).settings(), String::new(), tokio::time::interval(REREAD));
    loop {
        tick.tick().await;
        // whoever writes it may have it to themselves for a moment
        let Ok(now) = read_text(&file) else { continue };
        if rewritten(&mut app.read.lock().unwrap(), &mut last, now) {
            app.changed(false);
        }
    }
}

async fn engine(app: Arc<App>, mut orders: UnboundedReceiver<Order>) {
    if !app.accounts().ready() {
        // nothing is connected yet
        app.guiding.store(true, Ordering::Relaxed);
    }
    if app.guiding() {
        app.settings("");
    }
    loop {
        let (mut trouble, mut page) = (None, "");
        if app.guiding() {
            app.ball.engine(Engine::Off);
        } else if app.accounts().ready() {
            app.ball.engine(Engine::Starting);
            let end = work(&app, &mut orders).await;
            app.down();
            match end {
                End::Quit => return,
                End::Again => continue,
                End::Failed(why) => {
                    app.mode.lock().unwrap().failed();
                    let known = Trouble::of(&why, app.accounts().api());
                    trouble = Some(known.and_then(Trouble::cure).unwrap_or(Cure::Again));
                    page = known.map_or("", |k| app.accounts().page_about(k));
                    app.ball.engine(match known {
                        // what is wrong with it the user cannot know otherwise
                        Some(k) => Engine::Trouble { text: k.text(), button: k.button().into(), why: if k == Trouble::Unfit { why.replace(crate::trouble::OWN, "") } else { String::new() } },
                        None => Engine::Trouble { text: t("未能启动", "Couldn’t start").into(), button: t("重试", "Try again").into(), why },
                    });
                }
            }
        } else {
            trouble = Some(Cure::Settings);
            app.ball.engine(Engine::Trouble { text: t("未连接账号", "No account").into(), button: t("连接", "Connect").into(), why: String::new() });
        }
        loop {
            match orders.recv().await {
                None | Some(Order::Quit) => return,
                Some(Order::Changed { .. } | Order::ExecutionChanged) => break,
                Some(Order::Wish(Wish::Press(Press::Mend))) => match trouble {
                    Some(Cure::Again) => break,
                    Some(Cure::Settings) => app.settings(page),
                    Some(Cure::Web(what)) => settings_window::show(what),
                    None => {}
                },
                Some(Order::Wish(Wish::Press(Press::Menu))) => app.menu(),
                Some(Order::Wish(_)) => {}
            }
        }
    }
}

/// The whole program, until the user leaves it. `guide`: with the first steps, even if they have been done before.
pub fn start(guide: bool, early_local_test: bool) -> Result<()> {
    // the handle is never closed, so the name is taken as long as we are there
    let only = unsafe { CreateMutexW(None, false, w!("Local\\SayHand")) }.context("CreateMutexW");
    if only.is_ok() && unsafe { GetLastError() } == ERROR_ALREADY_EXISTS {
        if let Some(h) = tray::other() {
            tray::wake(h);
        }
        return Ok(());
    }
    let home = Home::of_the_program()?;
    home.prepare()?;
    let runtime = tokio::runtime::Builder::new_multi_thread().enable_all().build()?;
    let (orders, orders_rx) = unbounded_channel();
    let (buttons, wishes) = (StopButton::default(), orders.clone());
    let ball = Ball::start(buttons.clone(), move |w| drop(wishes.send(Order::Wish(w))))?;
    let app = Arc::new(App {
        ball,
        buttons,
        folder: home.0,
        orders,
        work: Mutex::default(),
        mode: Mutex::default(),
        early_local_test,
        ptt_binding: AtomicU8::new(0),
        face: Mutex::default(),
        fresh: AtomicBool::new(false),
        read: Mutex::default(),
        guiding: AtomicBool::new(guide),
        hidden: AtomicBool::new(false),
        off: Switch::default(),
        heard: Mutex::new(Heard::Typing),
        tray: AtomicIsize::new(0),
        runtime: runtime.handle().clone(),
    });
    app.accounts().apply_proxy();
    app.speak();
    *app.read.lock().unwrap() = read_text(&app.accounts().0.settings()).unwrap_or_default();
    runtime.spawn(reread(app.clone()));
    let ears = Arc::downgrade(&app);
    ui::set_front(move |f| {
        if let Some(app) = ears.upgrade() {
            app.told(f);
        }
    });
    let (working, handle) = (app.clone(), runtime.handle().clone());
    let engine = std::thread::spawn(move || {
        handle.block_on(engine(working.clone(), orders_rx));
        // also when it was Windows that wanted us to go
        match working.tray.load(Ordering::Relaxed) {
            0 => {}
            h => tray::leave(h),
        }
    });
    let end = tray::serve(app.clone());
    settings_window::close();
    app.quit();
    let _ = engine.join();
    app.ball.quit();
    runtime.shutdown_timeout(Duration::from_secs(1));
    end
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_the_user_has_switched_off_is_still_off_when_the_work_begins_anew() {
        let begins = |s: &Switch| s.args().contains(&"--start".to_string());
        let (on, off) = (Face { live: true, open: true, ..Default::default() }, Face { live: true, off: true, ..Default::default() });
        let s = Switch::default();
        assert!(begins(&s), "at first it listens");
        s.told(&Face::default(), &on);
        assert!(begins(&s));
        // the button at the top; and the work is gone before it can say anything
        s.turn(true);
        assert!(!begins(&s));
        s.told(&on, &Face { hears: true, ..on.clone() });
        assert!(!begins(&s), "that was before the press");
        // it begins anew: nothing is known about it, and then it says the same
        s.told(&Face::default(), &off);
        assert!(!begins(&s));
        // the user wants it again: with the button, or in a way that only the work knows of
        s.turn(false);
        assert!(begins(&s));
        s.told(&on, &off);
        assert!(!begins(&s), "the hotkey, or nobody was there for long");
        s.told(&off, &on);
        assert!(begins(&s));
        // a connection that is lost, or a key that is wrong, is no wish of the user's
        let lost = Face { open: false, lost: true, ..on.clone() };
        assert!(on.listens() && lost.listens() && !off.listens(), "whoever stops it while it waits does not want it to come back by itself");
        assert!(!Face { live: false, ..on.clone() }.listens() && !Face { live: false, ..lost.clone() }.listens());
        s.told(&on, &lost);
        s.told(&on, &Face { open: false, ..on.clone() });
        assert!(begins(&s));
    }

    #[test]
    fn the_settings_file_counts_once_somebody_is_done_with_it() {
        let (mut known, mut last) = ("a".to_string(), String::new());
        let mut see = |now: &str| rewritten(&mut known, &mut last, now.into());
        assert_eq!(["a", "a", "ab", "abc", "abc", "abc", "a", "a"].map(&mut see), [false, false, false, false, true, false, false, true]);
    }
}
