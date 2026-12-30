//! Explicit, authenticated loopback control of a single app-owned draft.
//! No audio, keyboard state, draft text or credentials travel on this socket.
use crate::app::App;
use std::{io::{Read, Write, ErrorKind}, net::{TcpListener, TcpStream, Ipv4Addr}, sync::{Arc, Mutex, atomic::{AtomicBool, AtomicU8, AtomicUsize, Ordering}}, thread, time::{Duration, Instant}};

const PENDING: u8 = 0;
const READY: u8 = 1;
const ENDING: u8 = 2;
const COMMITTING: u8 = 3;
const DONE: u8 = 4;
const CANCELED: u8 = 5;
const ACK_LIMIT: Duration = Duration::from_millis(1300);
const HOLD_LIMIT: Duration = Duration::from_secs(95);
const SETTLE_LIMIT: Duration = Duration::from_secs(6);
static ACTIVE: AtomicBool = AtomicBool::new(false);
static NEXT: AtomicUsize = AtomicUsize::new(1);

pub fn active() -> bool { ACTIVE.load(Ordering::Acquire) }

#[derive(Debug)]
pub struct Session {
    id: usize,
    phase: AtomicU8,
    hwnd: AtomicUsize,
    born: Instant,
    runner: Mutex<Option<Arc<AtomicBool>>>,
}
impl PartialEq for Session {
    fn eq(&self, that: &Self) -> bool { self.id == that.id }
}
impl Session {
    pub fn new() -> Arc<Self> { Arc::new(Self { id: NEXT.fetch_add(1, Ordering::Relaxed), phase: AtomicU8::new(PENDING), hwnd: AtomicUsize::new(0), born: Instant::now(), runner: Mutex::new(None) }) }
    pub fn pending(&self) -> bool { self.phase.load(Ordering::Acquire) == PENDING && self.born.elapsed() < ACK_LIMIT }
    pub fn ready(&self, hwnd: usize, focused: bool) -> bool {
        if !focused || hwnd == 0 || !self.pending() { self.cancel(); return false; }
        self.hwnd.store(hwnd, Ordering::Release);
        self.phase.compare_exchange(PENDING, READY, Ordering::AcqRel, Ordering::Acquire).is_ok()
    }
    pub fn bind_runner(&self, runner: Arc<AtomicBool>) { *self.runner.lock().unwrap() = Some(runner); }
    pub fn belongs_to(&self, runner: &Arc<AtomicBool>) -> bool { self.runner.lock().unwrap().as_ref().is_some_and(|r| Arc::ptr_eq(r, runner)) }
    pub(crate) fn ready_hwnd(&self) -> Option<usize> { (self.phase.load(Ordering::Acquire) == READY).then(|| self.hwnd.load(Ordering::Acquire)) }
    pub fn end(&self) -> bool { self.phase.compare_exchange(READY, ENDING, Ordering::AcqRel, Ordering::Acquire).is_ok() }
    pub fn ending(&self) -> bool { self.phase.load(Ordering::Acquire) == ENDING }
    pub fn cancelled(&self) -> bool { self.phase.load(Ordering::Acquire) == CANCELED }
    pub fn done(&self) -> bool { matches!(self.phase.load(Ordering::Acquire), DONE | CANCELED) }
    pub fn cancel(&self) {
        let _ = self.phase.fetch_update(Ordering::AcqRel, Ordering::Acquire, |p| if matches!(p, DONE | CANCELED) { None } else { Some(CANCELED) });
    }
    pub fn claim(&self) -> bool { self.phase.compare_exchange(ENDING, COMMITTING, Ordering::AcqRel, Ordering::Acquire).is_ok() }
    pub fn commit(&self) -> bool { self.phase.compare_exchange(COMMITTING, DONE, Ordering::AcqRel, Ordering::Acquire).is_ok() }
}

#[derive(Default)]
pub struct Settle {
    release: Option<Instant>,
    changed: Option<Instant>,
    revision: u64,
    last: String,
}
#[derive(Debug, PartialEq, Eq)]
pub enum Poll { Wait, Cancel, Submit(String) }
impl Settle {
    pub fn tick(&mut self, now: Instant, focused: bool, composing: bool, revision: u64, text: String) -> Poll {
        if !focused { return Poll::Cancel; }
        let release = *self.release.get_or_insert(now);
        if now.duration_since(release) >= SETTLE_LIMIT { return Poll::Cancel; }
        if self.changed.is_none() || self.revision != revision || self.last != text || composing {
            self.changed = Some(now);
            self.revision = revision;
            self.last = text;
        }
        let quiet = now.duration_since(self.changed.unwrap()) >= Duration::from_millis(900);
        if now.duration_since(release) >= Duration::from_millis(1500) && quiet && !composing {
            let text = self.last.trim();
            if !text.is_empty() { return Poll::Submit(text.to_owned()); }
        }
        Poll::Wait
    }
}

fn valid_key(k: &str) -> bool { k.len() == 64 && k.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)) }
fn authenticate(line: &str, key: &str, command: &str) -> bool {
    if !valid_key(key) { return false; }
    let Some(token) = line.strip_prefix("SAYHAND_PTT/1 ").and_then(|v| v.strip_suffix(command)) else { return false };
    if token.len() != 64 { return false; }
    token.bytes().zip(key.bytes()).fold(0u8, |diff,(a,b)| diff | (a ^ b)) == 0
}

fn read_line(socket: &mut TcpStream, limit: Instant, stop: &AtomicBool, session: Option<&Session>) -> Option<String> {
    let mut line = Vec::new();
    while Instant::now() < limit && !stop.load(Ordering::Acquire) && !session.is_some_and(Session::done) {
        let mut b=[0u8;1];
        match socket.read(&mut b) {
            Ok(0) => return None,
            Ok(_) if b[0] == b'\n' => return String::from_utf8(line).ok(),
            Ok(_) if b[0].is_ascii() && b[0] >= b' ' && line.len() < 100 => line.push(b[0]),
            Ok(_) => return None,
            Err(e) if matches!(e.kind(), ErrorKind::TimedOut | ErrorKind::WouldBlock | ErrorKind::Interrupted) => {},
            Err(_) => return None,
        }
    }
    None
}

struct Active(Arc<Session>);
impl Drop for Active { fn drop(&mut self) { if !self.0.done() { self.0.cancel(); } ACTIVE.store(false, Ordering::Release); } }

fn connection(mut socket: TcpStream, key: &str, open: impl Fn(Arc<Session>)->bool, stop: &AtomicBool) {
    let hello_at=Instant::now();
    if socket.set_read_timeout(Some(Duration::from_millis(80))).is_err() || socket.set_write_timeout(Some(Duration::from_millis(120))).is_err() { return; }
    let hello=read_line(&mut socket, hello_at + Duration::from_millis(900), stop, None);
    if hello.as_deref().is_some_and(|s| authenticate(s,key," PING")) { let _=socket.write_all(b"PONG\n"); return; }
    if !hello.as_deref().is_some_and(|s| authenticate(s,key," BEGIN")) { let _=socket.write_all(b"REJECT\n"); return; }
    let session=Session::new();
    if ACTIVE.compare_exchange(false,true,Ordering::AcqRel,Ordering::Acquire).is_err() { let _=socket.write_all(b"BUSY\n"); return; }
    let _active = Active(session.clone());
    if !open(session.clone()) {
        session.cancel(); let _=socket.write_all(b"BUSY\n");
    } else {
        let deadline = hello_at + ACK_LIMIT;
        let _ = socket.set_read_timeout(Some(Duration::from_millis(25)));
        loop {
            // Release before READY is cancellation, even when the editor has not
            // finished creating its HWND. Never let a stale request focus/send.
            let mut probe = [0u8;1];
            match socket.peek(&mut probe) {
                Ok(_) => { session.cancel(); break; },
                Err(e) if matches!(e.kind(), ErrorKind::TimedOut | ErrorKind::WouldBlock | ErrorKind::Interrupted) => {},
                Err(_) => { session.cancel(); break; },
            }
            if let Some(hwnd)=session.ready_hwnd() {
                if Instant::now() >= deadline || socket.write_all(format!("READY {hwnd}\n").as_bytes()).is_err() { session.cancel(); break; }
                let _ = socket.set_read_timeout(Some(Duration::from_millis(80)));
                let line=read_line(&mut socket, hello_at + HOLD_LIMIT, stop, Some(&session));
                if line.as_deref() == Some("END") && session.end() {
                    let _=socket.write_all(b"ACCEPTED\n");
                    drop(socket);
                    let limit=Instant::now()+SETTLE_LIMIT+Duration::from_secs(1);
                    while !session.done() && !stop.load(Ordering::Acquire) && Instant::now()<limit { thread::sleep(Duration::from_millis(25)); }
                    if !session.done() { session.cancel(); }
                    // Let the existing agent receive its queued final instruction before accepting another press.
                    let quiet=Instant::now()+Duration::from_secs(2);
                    while !stop.load(Ordering::Acquire) && Instant::now()<quiet { thread::sleep(Duration::from_millis(50)); }
                } else { session.cancel(); }
                break;
            }
            if session.done() || Instant::now()>=deadline || stop.load(Ordering::Acquire) {
                session.cancel(); let _=socket.write_all(b"REJECT\n"); break;
            }
            thread::sleep(Duration::from_millis(10));
        }
    }
}

pub struct Server { stop: Arc<AtomicBool>, worker: Option<thread::JoinHandle<()>> }
impl Server {
    pub fn start(app: Arc<App>) -> Option<Self> {
        // Both must be explicitly supplied by the same launcher. Never print the token.
        let key=std::env::var("SAYHAND_RUSTMOTE_KEY").ok()?;
        let port=std::env::var("SAYHAND_RUSTMOTE_PORT").ok()?.parse::<u16>().ok().filter(|p| *p!=0)?;
        if !valid_key(&key) { return None; }
        let listener=TcpListener::bind((Ipv4Addr::LOCALHOST,port)).ok()?;
        listener.set_nonblocking(true).ok()?;
        let stop=Arc::new(AtomicBool::new(false)); let closing=stop.clone();
        let worker=thread::Builder::new().name("sayhand-rustmote".into()).spawn(move || {
            let mut workers: Vec<thread::JoinHandle<()>> = Vec::new();
            while !closing.load(Ordering::Acquire) {
                let mut i=0;
                while i<workers.len() { if workers[i].is_finished() { let _=workers.swap_remove(i).join(); } else { i+=1; } }
                match listener.accept() {
                    Ok((socket,peer)) if peer.ip().is_loopback() && workers.len()<4 => {
                        let (key,app,stop)=(key.clone(),app.clone(),closing.clone());
                        if let Ok(w)=thread::Builder::new().spawn(move || connection(socket,&key,|session|app.open_remote_draft(session),&stop)) { workers.push(w); }
                    }
                    Ok(_) => {},
                    Err(e) if e.kind()==ErrorKind::WouldBlock => thread::sleep(Duration::from_millis(30)),
                    Err(_) => break,
                }
            }
            for w in workers { let _=w.join(); }
        }).ok()?;
        Some(Self { stop, worker:Some(worker) })
    }
}
impl Drop for Server {
    fn drop(&mut self) { self.stop.store(true, Ordering::Release); if let Some(w)=self.worker.take() { let _=w.join(); } }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test] fn rustmote_protocol_authentication_and_single_commit() {
        let k="a".repeat(64); assert!(authenticate(&format!("SAYHAND_PTT/1 {k} PING"),&k," PING")); assert!(authenticate(&format!("SAYHAND_PTT/1 {k} BEGIN"),&k," BEGIN"));
        assert!(!authenticate(&format!("SAYHAND_PTT/1 {} BEGIN","b".repeat(64)),&k," BEGIN"));
        let s=Session::new(); assert!(!s.end()); assert!(!s.ready(1,false)); assert!(s.cancelled());
        let s=Session::new(); assert!(s.ready(42,true)); assert_eq!(s.ready_hwnd(),Some(42)); assert!(s.end()); assert!(!s.end()); assert!(s.claim()); assert!(!s.claim()); assert!(s.commit()); assert!(!s.commit());
        let s=Session::new(); assert!(s.ready(42,true)); assert!(s.end()); s.cancel(); assert!(!s.claim());
    }
    #[test] fn rustmote_loopback_reads_only_bounded_ascii_lines() {
        let listener=TcpListener::bind((Ipv4Addr::LOCALHOST,0)).unwrap();
        let addr=listener.local_addr().unwrap();
        let t=thread::spawn(move || {
            let (mut client,_)=listener.accept().unwrap();
            client.set_read_timeout(Some(Duration::from_millis(30))).unwrap();
            let stop=AtomicBool::new(false);
            assert_eq!(read_line(&mut client,Instant::now()+Duration::from_secs(2),&stop,None).as_deref(),Some("CANCEL"));
            assert!(read_line(&mut client,Instant::now()+Duration::from_secs(2),&stop,None).is_none());
        });
        let mut client=TcpStream::connect(addr).unwrap();client.write_all(b"CANCEL\n").unwrap();drop(client);t.join().unwrap();
    }
    #[test] fn rustmote_tcp_authenticated_server_handshake_and_eof() {
        let listener=TcpListener::bind((Ipv4Addr::LOCALHOST,0)).unwrap();
        let addr=listener.local_addr().unwrap();
        let key="a".repeat(64); let server_key=key.clone();
        let (opened, sessions)=std::sync::mpsc::channel();
        let server=thread::spawn(move || {
            let stop=AtomicBool::new(false);
            for _ in 0..4 {
                let (socket,peer)=listener.accept().unwrap();
                assert!(peer.ip().is_loopback());
                connection(socket,&server_key,|s| { assert!(s.ready(42,true)); opened.send(s).unwrap(); true },&stop);
            }
        });
        let response=|client:&mut TcpStream| read_line(client,Instant::now()+Duration::from_secs(3),&AtomicBool::new(false),None).unwrap();
        let connect=|| { let c=TcpStream::connect(addr).unwrap(); c.set_read_timeout(Some(Duration::from_millis(80))).unwrap(); c };
        let mut ping=connect();ping.write_all(format!("SAYHAND_PTT/1 {key} PING\n").as_bytes()).unwrap();assert_eq!(response(&mut ping),"PONG");assert!(sessions.try_recv().is_err());drop(ping);
        let mut bad=connect();bad.write_all(format!("SAYHAND_PTT/1 {} BEGIN\n","b".repeat(64)).as_bytes()).unwrap();assert_eq!(response(&mut bad),"REJECT");assert!(sessions.try_recv().is_err());drop(bad);
        let mut canceled=connect();canceled.write_all(format!("SAYHAND_PTT/1 {key} BEGIN\n").as_bytes()).unwrap();assert_eq!(response(&mut canceled),"READY 42");
        let s=sessions.recv_timeout(Duration::from_secs(2)).unwrap();drop(canceled);
        let until=Instant::now()+Duration::from_secs(2);while !s.cancelled() && Instant::now()<until {thread::sleep(Duration::from_millis(5));}
        assert!(s.cancelled() && !s.claim());
        let mut client=connect();client.write_all(format!("SAYHAND_PTT/1 {key} BEGIN\n").as_bytes()).unwrap();assert_eq!(response(&mut client),"READY 42");
        let s=sessions.recv_timeout(Duration::from_secs(2)).unwrap();client.write_all(b"END\n").unwrap();assert_eq!(response(&mut client),"ACCEPTED");
        assert!(s.claim() && s.commit() && !s.commit());server.join().unwrap();
    }
    #[test] fn rustmote_settle_rewrite_composition_empty_focus_and_timeout() {
        let t=Instant::now(); let ms=|n|t+Duration::from_millis(n);
        let mut s=Settle::default();
        assert_eq!(s.tick(t,true,false,0,"草稿".into()),Poll::Wait);
        assert_eq!(s.tick(ms(900),true,true,1,"草稿".into()),Poll::Wait);
        assert_eq!(s.tick(ms(1300),true,false,2,"最后润色".into()),Poll::Wait);
        assert_eq!(s.tick(ms(2199),true,false,2,"最后润色".into()),Poll::Wait);
        assert_eq!(s.tick(ms(2200),true,false,2,"最后润色".into()),Poll::Submit("最后润色".into()));
        let mut floor=Settle::default(); assert_eq!(floor.tick(t,true,false,0,"done".into()),Poll::Wait); assert_eq!(floor.tick(ms(1499),true,false,0,"done".into()),Poll::Wait); assert_eq!(floor.tick(ms(1500),true,false,0,"done".into()),Poll::Submit("done".into()));
        let mut s=Settle::default(); assert_eq!(s.tick(t,true,false,0,"".into()),Poll::Wait); assert_eq!(s.tick(ms(6000),true,false,0,"".into()),Poll::Cancel);
        let mut s=Settle::default(); assert_eq!(s.tick(t,false,false,0,"never".into()),Poll::Cancel);
    }
}
