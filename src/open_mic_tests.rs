//! An open microphone without Live: what is sent and when, what the words lead to, and who has to agree before anything is done.
use super::*;
use crate::config::Api;
use crate::transcriber::{Transcriber, tests as service};
use crate::voice::{self, tests::noise};

fn open(name: &str) -> Rig {
    let mut r = rig(name);
    r.a.hearing = Hearing::Open(Arc::new(Transcriber::new(service::to(Api::DeepSeek, "http://127.0.0.1:9/"), Key::fake("k")).unwrap()));
    r.a.cfg.provider.ahead = true;
    // it has been listening for a while
    r.a.deaf_until -= Duration::from_secs(60);
    r
}

const CLICK: Action = Action::Click { x: 100, y: 100 };

#[tokio::test]
async fn third_party_handsfree_waits_for_the_pause_and_uses_no_live_verdict() {
    let mut r = open("custom-handsfree");
    r.a.cfg.provider.live = crate::config::TRANSCRIBE.into();
    r.a.cfg.provider.ahead = false;
    r.a.cfg.model.quick = false;
    r.said("打开", 0, true);
    assert!(r.a.flights.is_empty(), "an unfinished phrase must not be acted on");
    r.said("QQ。", 0, false);
    assert_eq!(r.a.task.heard, "打开QQ。");
    assert!(r.asked_now().iter().any(|q| q.0 == "speech" && !q.1), "the selected model receives the completed command directly");
    assert!(!r.written().contains("\"meant\""), "no cloud speech or auxiliary verdict is required");
}

#[tokio::test]
async fn handsfree_final_pause_does_not_restart_a_stopped_task() {
    let mut r = open("custom-handsfree-stopped");
    r.a.cfg.provider.live = crate::config::TRANSCRIBE.into();
    r.a.cfg.provider.ahead = false;
    r.a.cfg.model.quick = false;
    r.said("打开QQ", 0, true);
    r.a.deaf_until = Instant::now() + Duration::from_secs(5);
    r.a.on_listen(ListenEv::Coming(false));
    assert!(r.a.flights.is_empty(), "a late pause after stop must not revive speech");
}

#[tokio::test]
async fn handsfree_confirmation_waits_for_a_complete_yes_and_stop_still_works() {
    let mut r = open("custom-handsfree-confirm");
    r.a.cfg.provider.live = crate::config::TRANSCRIBE.into();
    r.a.cfg.provider.ahead = false;
    r.a.cfg.model.quick = false;
    r.said("发出去。", 900, false);
    let id = r.flight();
    r.reply(id, Action::AskConfirm { what: "发送这条消息".into() });
    assert!(r.a.confirm.is_some());
    r.a.task.last_heard -= Duration::from_secs(3);
    r.said("确认", 900, true);
    assert!(r.a.confirm.is_some(), "a partial phrase is not confirmation");
    r.a.on_listen(ListenEv::Coming(false));
    r.a.on_tick();
    assert!(r.a.confirm.is_none());

    r.a.task.last_heard -= Duration::from_secs(3);
    r.said("停！", 700, true);
    assert!(r.a.stopped && r.a.flights.is_empty(), "stop remains local even when more audio is coming");
}

impl Rig {
    /// Somebody said this for half a second, and since then `ago` ms have passed. `more`: they are speaking already again.
    fn said(&mut self, text: &str, ago: u64, more: bool) {
        let ended = Instant::now() - Duration::from_millis(ago);
        self.a.on_listen(ListenEv::Words { text: text.into(), began: ended - Duration::from_millis(500), ended, more });
        self.a.on_tick();
    }
    /// Whether all of it so far was meant for us, and whether it is enough to begin with.
    fn verdict(&mut self, meant: f64, clear: bool) {
        let (task, heard) = (self.a.task.id, self.a.task.heard.len());
        self.a.on(Ev::Meant(Meant { task, heard, again: false, ms: 400, meant: Ok(meant), clear }));
        self.a.on_tick();
    }
    /// Why each question with a picture was asked, and whether its answer still has to wait.
    fn asked_now(&self) -> Vec<(&'static str, bool)> {
        self.a.flights.values().filter(|f| !f.quick && !f.used).map(|f| (f.why, f.ahead.is_some())).collect()
    }
}

#[tokio::test]
async fn the_first_step_waits_for_the_word_that_it_is_wanted() {
    let mut r = open("open-ahead");
    r.said("点一下这个按钮。", 900, false);
    assert_eq!(r.asked_now(), [("ahead", true)]);
    assert!(r.a.flights.values().any(|f| f.quick && f.ahead.is_some()), "and the quick one");
    assert_eq!(r.tag().0, "", "nobody knows yet whether it is for us");
    // the answer is here first, and nothing comes of it
    let id = r.flight();
    r.reply(id, CLICK);
    for _ in 0..3 {
        r.a.on_tick();
    }
    assert!(r.presses().is_empty() && r.a.acting.is_none() && r.asked_now() == [("ahead", true)]);
    r.verdict(0.99, true);
    assert_eq!(r.presses(), ["click(100, 100)"], "at once, without another question");
    assert!(r.asked_now().iter().all(|q| q.0 == "ahead" && !q.1), "{:?}", r.asked_now());
    // the other way round: once it is wanted, the answer counts as it comes
    let mut r = open("open-ahead-2");
    r.said("点一下这个按钮。", 900, false);
    let id = r.flight();
    r.verdict(0.99, true);
    assert!(r.presses().is_empty() && r.asked_now() == [("ahead", false)]);
    r.a.on_tick();
    assert_eq!(r.asked_now().len(), 1, "it was known that these were all the words, so nobody asks again because of silence");
    r.reply(id, CLICK);
    assert_eq!(r.presses(), ["click(100, 100)"]);
}

#[tokio::test]
async fn what_is_not_for_us_leads_to_nothing() {
    let mut r = open("open-chatter");
    r.said("他昨天说那个按钮要点一下。", 900, false);
    let id = r.flight();
    r.reply(id, CLICK);
    r.verdict(0.2, true);
    assert!(r.a.flights.is_empty() && r.presses().is_empty() && !r.a.task.engaged);
    // people talk to each other: nothing is asked ahead any more, but whatever is for us still is asked about
    r.said("对，他就是这么说的。", 900, false);
    assert!(r.a.flights.is_empty());
    r.verdict(0.5, true);
    assert_eq!(r.asked_now(), [("speech", false)], "rather once too often than not at all");
    // what was nearly for us does not make it chatter: the next one is thought about ahead again
    let mut r = open("open-nearly");
    r.said("嘿，那谁。", 900, false);
    r.verdict(0.45, true);
    assert!(r.a.flights.is_empty() && !r.a.task.engaged, "not sure enough");
    r.said("把窗口关了。", 900, false);
    assert_eq!(r.asked_now(), [("ahead", true)]);
    // what is forgotten again has cost nothing but the verdict
    let mut r = open("open-forgotten");
    r.a.cfg.provider.ahead = false;
    r.said("今天真冷。", 900, false);
    r.verdict(0.0, true);
    assert!(r.a.flights.is_empty());
    r.silence(9000);
    assert!(r.a.task.heard.is_empty());
}

#[tokio::test]
async fn whoever_judges_knows_what_we_have_answered() {
    let mut r = open("open-answer");
    r.said("查一下图书馆开了没。", 900, false);
    assert_eq!(r.a.last_line().unwrap(), (String::new(), "查一下图书馆开了没。".into()));
    let id = r.flight();
    r.verdict(0.99, true);
    let answer = format!("已经开了，\n今天到 21:00。{}", "很长".repeat(400));
    r.answers(id, vec![say_so(&answer, true)]);
    r.a.chatter = Some(Instant::now());
    // nobody has said anything since, so there is nothing new to judge
    assert_eq!(r.a.last_line().unwrap().1, "查一下图书馆开了没。");
    r.a.lines.iter_mut().for_each(|l| l.at -= Duration::from_secs(5));
    r.said("居然开了吗？", 100, false);
    let (before, last) = r.a.last_line().unwrap();
    assert_eq!(last, "居然开了吗？", "not in one line with the answer");
    assert!(before.starts_with("听到：查一下图书馆开了没。\n助手：已经开了， 今天到 21:00。很长") && before.lines().count() == 2, "{before}");
    assert!(before.chars().count() < 340, "the beginning of it is enough");
    // whoever is answered is no longer among people who only talk to each other
    r.a.we_said("好的");
    assert!(r.a.chatter.is_none());
    // with a key held there is no such question
    let mut r = rig("open-answer-held");
    r.a.we_said("好的");
    assert!(r.a.lines.is_empty());
}

#[tokio::test]
async fn a_verdict_counts_only_for_all_of_the_words() {
    let mut r = open("open-late");
    r.said("他说", 500, true);
    let (task, heard) = (r.a.task.id, r.a.task.heard.len());
    r.said("把窗口关了", 500, false);
    r.a.on(Ev::Meant(Meant { task, heard, again: false, ms: 400, meant: Ok(0.99), clear: true }));
    assert_eq!(r.asked_now(), [("ahead", true)], "asked with all of them, and still waiting");
    assert!(r.a.task.heard == "他说把窗口关了" && !r.a.task.engaged);
    // no answer: asked once more, and then it is not for us
    let heard = r.a.task.heard.len();
    r.a.on(Ev::Meant(Meant { task, heard, again: false, ms: 2000, meant: Err("超时".into()), clear: true }));
    assert_eq!(r.asked_now(), [("ahead", true)]);
    r.a.on(Ev::Meant(Meant { task, heard, again: true, ms: 2000, meant: Err("超时".into()), clear: true }));
    assert!(r.a.flights.is_empty() && !r.a.task.engaged);
}

#[tokio::test]
async fn nobody_has_paused_while_somebody_speaks() {
    let mut r = open("open-more");
    r.a.cfg.live.ask_every_ms = 0;
    r.said("帮我在那个", 900, true);
    assert!(r.log().contains("still talking"), "{}", r.log());
    r.verdict(0.99, false);
    for _ in 0..3 {
        r.a.on_tick();
    }
    assert_eq!(r.asked_now(), [("ahead", true)], "for us, but not enough to begin with");
    // it was all the same: the answer that is there already counts
    r.a.on_listen(ListenEv::Coming(false));
    r.a.on_tick();
    assert_eq!(r.asked_now(), [("ahead", false)]);
    // whoever goes on speaking for long is looked at after a while in any case
    let mut r = open("open-long");
    r.said("帮我在那个", 900, true);
    r.verdict(0.99, false);
    later_on(&mut r, 3000);
    assert_eq!(r.asked_now(), [("ahead", false)]);
}

#[tokio::test]
async fn while_a_task_is_going_on_all_of_it_goes_to_the_model() {
    let mut r = open("open-task");
    r.said("点一下这个按钮。", 900, false);
    r.verdict(0.99, true);
    let id = r.flight();
    r.reply(id, CLICK);
    r.done(true);
    r.a.drop_flights(|_| true);
    (r.a.look, r.a.dirty) = (None, false);
    assert!(r.a.open());
    r.a.task.last_heard -= Duration::from_secs(3);
    r.said("他说往下一点。", 900, false);
    assert_eq!(r.asked_now(), [("silence", false)], "at once, and without a verdict");
    assert!(!r.a.flights.values().any(|f| f.quick));
    assert!(r.log().contains("点一下这个按钮。\n他说往下一点。"), "{}", r.log());
}

#[tokio::test]
async fn stop_stops_even_if_more_is_being_said() {
    let mut r = open("open-stop");
    r.said("点一下这个按钮。", 900, false);
    r.verdict(0.99, true);
    let id = r.flight();
    r.reply(id, CLICK);
    assert!(r.a.acting.is_some());
    r.a.task.last_heard -= Duration::from_secs(3);
    let task = r.a.task.id;
    r.said("停！", 700, true);
    assert!(r.a.task.id != task && r.a.stopped && r.a.flights.is_empty());
    // stopped with a key: what was said before that does not count, what is said right after it does
    r.a.on_guard(GuardEv::Stop);
    r.said("再点一下", 100, false);
    assert!(r.a.task.heard.is_empty() && r.a.flights.is_empty());
    std::thread::sleep(Duration::from_millis(40));
    let now = Instant::now();
    r.a.on_listen(ListenEv::Words { text: "打开记事本".into(), began: now - Duration::from_millis(20), ended: now, more: false });
    assert_eq!(r.a.task.heard, "打开记事本");
}

#[tokio::test]
async fn a_yes_is_not_taken_for_one_before_the_sentence_is_over() {
    let ask = |name: &str| {
        let mut r = open(name);
        r.said("发出去。", 900, false);
        r.verdict(0.99, true);
        let id = r.flight();
        r.reply(id, Action::AskConfirm { what: "发送这条消息".into() });
        assert!(r.a.confirm.is_some());
        r.a.task.last_heard -= Duration::from_secs(3);
        r
    };
    let mut r = ask("open-yes");
    r.said("确认", 900, true);
    assert!(r.a.confirm.is_some());
    r.said("一下收件人。", 900, false);
    assert!(r.a.confirm.is_some(), "that is no yes");
    r.verdict(0.99, true);
    assert!(r.a.confirm.is_none() && r.asked_now().iter().any(|q| q.0 == "speech"), "something else was wanted: {:?}", r.asked_now());
    let mut r = ask("open-yes-2");
    r.said("确认", 900, true);
    r.a.on_listen(ListenEv::Coming(false));
    r.a.on_tick();
    assert!(r.a.confirm.is_none());
}

#[tokio::test]
async fn it_stays_open_and_remembers_the_last_lines() {
    let mut r = open("open-lines");
    r.a.cfg.session.away_s = 1;
    for n in 0..9 {
        r.a.lines.iter_mut().for_each(|l| l.at -= Duration::from_secs(5));
        r.said(&format!("第{n}句"), 100, false);
    }
    r.said("还有", 0, false);
    let lines: Vec<&str> = r.a.lines.iter().map(|l| l.text.as_str()).collect();
    assert_eq!((lines.len(), lines[0], lines[6]), (7, "第2句", "第8句还有"));
    r.a.stop_task("x");
    let long_ago = Instant::now() - Duration::from_secs(30);
    (r.a.last_voice, r.a.task.touched, r.a.task.last_heard) = (long_ago, long_ago, long_ago);
    r.a.on_tick();
    assert!(r.a.session.is_some(), "nobody said anything, and that costs nothing");
}

/// What the listener makes of this sound, all of it there at once. `reply`: what the service answers to each piece, by its number and its seconds;
/// the numbers of two that are sent together are a matter of luck.
async fn listened(name: &str, sound: Vec<Vec<i16>>, reply: impl Fn(usize, f64) -> (u16, &'static str) + Send + Sync + 'static) -> (Vec<String>, usize) {
    let r = rig(name);
    let (url, mut got) = service::stand_in(move |n, sent| {
        let (status, text) = reply(n, sent.samples.len() as f64 / audio::RATE as f64);
        (status, json!({"text": text}).to_string())
    })
    .await;
    let by = Arc::new(Transcriber::new(service::to(Api::DeepSeek, &url), Key::fake("k")).unwrap());
    let ((tx, rx), all) = (mpsc::unbounded_channel(), Arc::new(std::sync::Mutex::new(vec![])));
    let seen = all.clone();
    let t = tokio::spawn(open_mic::listen(by, rx, voice::Gate::default(), r.a.ledger.clone(), r.a.log.clone(), move |e| {
        seen.lock().unwrap().push(match e {
            ListenEv::Up { .. } => "up".into(),
            ListenEv::Coming(c) => format!("coming {c}"),
            ListenEv::Words { text, more, began, ended } => {
                assert!(began <= ended);
                format!("{text} {more}")
            }
            ListenEv::Warn(e) => format!("warn {}", e.contains("400")),
            _ => "?".into(),
        })
    }));
    for part in sound {
        part.chunks_exact(audio::CHUNK).for_each(|c| tx.send(c.to_vec()).unwrap());
        tokio::time::sleep(Duration::from_millis(400)).await;
    }
    drop(tx);
    t.await.unwrap();
    let sent = std::iter::from_fn(|| got.try_recv().ok()).count();
    let all = all.lock().unwrap().clone();
    (all, sent)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn words_come_in_order_and_silence_sends_nothing() {
    let (speech, quiet) = (service::speech, |s| noise(s, 60));
    let (all, sent) = listened("listen-nothing", vec![quiet(6.0)], |_, _| (200, "?")).await;
    assert_eq!((all, sent), (vec!["up".to_string()], 0));
    // the first piece takes the longest
    let two = vec![[quiet(1.0), speech(1.0), quiet(0.6), speech(0.5), quiet(0.6)].concat()];
    let (all, sent) = listened("listen-order", two, |_, seconds| {
        let first = seconds > 1.0;
        if first {
            std::thread::sleep(Duration::from_millis(150));
        }
        (200, if first { "一" } else { "二" })
    })
    .await;
    assert_eq!((all.join(", ").as_str(), sent), ("up, coming true, 一 true, 二 false", 2));
    // a short gap is no pause: what was sent too early is not told
    let gap = vec![[quiet(1.0), speech(1.0), quiet(0.24)].concat(), [speech(1.0), quiet(0.6)].concat()];
    let (all, sent) = listened("listen-gap", gap, |_, seconds| (200, if seconds < 1.8 { "半句" } else { "整句" })).await;
    assert_eq!((all.join(", ").as_str(), sent), ("up, coming true, 整句 false", 2));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn noise_and_failures_hold_nobody_up() {
    let one = || [noise(0.4, 60), service::speech(0.5), noise(0.6, 60)].concat();
    // what turned out to be no words is no reason to wait the next time
    let (all, _) = listened("listen-noise", vec![one(), one(), one(), one()], |n, _| (200, if n < 2 { "。" } else { "好" })).await;
    assert_eq!(all.join(", "), "up, coming true, coming false, 好 false, coming true, 好 false");
    // and it is told once that the service fails, not every time
    let (all, _) = listened("listen-fails", vec![one(), one(), one(), one()], |n, _| if n == 2 { (200, "好") } else { (400, "") }).await;
    assert_eq!(all.iter().filter(|e| *e == "warn true").count(), 2, "{all:?}");
}
