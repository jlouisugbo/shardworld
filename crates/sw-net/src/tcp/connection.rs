//! Threads and handshake of a single TCP connection.
//!
//! The dialer sends `LinkHello`, the listener answers with its own, and the dialer confirms with
//! a `LinkAck`. The confirmation lets the listener ignore a connection the dialer already gave
//! up on, whose hello may be out of date.

use std::io::{BufReader, Read, Write as _};
use std::net::{TcpListener, TcpStream};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::{self, JoinHandle};

use serde::{Deserialize, Serialize};
use sw_proto::{
    ActorId, FrameKind, HEADER_LEN, MAX_FRAME, ProtoError, decode_body, decode_header, encode_body,
    encode_frame,
};

use super::TcpConfig;
use super::session::{Epoch, Session, WriteKind};
use crate::error::NetError;
use crate::link::Frame;
use crate::port_plan::HostPort;

/// Bodies of `LinkHello` and `LinkAck` are a few varints.
const MAX_LINK_CONTROL: u32 = 64;

#[derive(Serialize, Deserialize)]
struct LinkHello {
    from: ActorId,
    last_received_seq: u64,
}

#[derive(Serialize, Deserialize)]
struct LinkAck {
    seq: u64,
}

fn encode_control<T: Serialize>(kind: FrameKind, value: &T) -> Result<Vec<u8>, NetError> {
    let mut wire = Vec::new();
    encode_frame(kind, &encode_body(value)?, &mut wire);
    Ok(wire)
}

fn read_frame(reader: &mut impl Read, max_len: u32) -> Result<Frame, NetError> {
    let mut header = [0_u8; HEADER_LEN];
    reader.read_exact(&mut header)?;
    let header = decode_header(&header)?;
    let max = match header.kind {
        FrameKind::LinkHello | FrameKind::LinkAck => max_len.min(MAX_LINK_CONTROL),
        FrameKind::Heartbeat => 0,
        FrameKind::Envelope | FrameKind::ClientBatch | FrameKind::ClientInput => max_len,
    };
    if header.len > max {
        return Err(ProtoError::TooLarge {
            len: header.len,
            max,
        }
        .into());
    }
    // `read_to_end` grows with the bytes that arrive; the declared length alone allocates nothing.
    let mut body = Vec::new();
    let got = reader.take(header.len.into()).read_to_end(&mut body)?;
    if got < header.len as usize {
        return Err(NetError::Io(std::io::ErrorKind::UnexpectedEof));
    }
    Ok(Frame {
        kind: header.kind,
        body,
    })
}

fn read_control<T: for<'de> Deserialize<'de>>(
    stream: &mut &TcpStream,
    expected: FrameKind,
) -> Result<T, NetError> {
    let frame = read_frame(stream, MAX_LINK_CONTROL)?;
    if frame.kind != expected {
        return Err(NetError::Proto(ProtoError::Decode(format!(
            "expected {expected:?}, got {:?}",
            frame.kind
        ))));
    }
    Ok(decode_body(&frame.body)?)
}

/// Reads from the socket and records that the peer is alive.
struct Heard<'a> {
    stream: &'a TcpStream,
    session: &'a Session,
}

impl Read for Heard<'_> {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        let n = self.stream.read(buf)?;
        if n > 0 {
            self.session.heard();
        }
        Ok(n)
    }
}

/// Whether the peer broke the protocol, as opposed to the connection merely ending.
fn is_fatal(error: &NetError) -> bool {
    match error {
        NetError::Io(_) | NetError::Closed => false,
        NetError::SeqGap { .. }
        | NetError::ResumeMismatch { .. }
        | NetError::Proto(_)
        | NetError::UnknownPeer(_)
        | NetError::LinkDead(_)
        | NetError::SendBufferFull(_)
        | NetError::NotConnected(_)
        | NetError::ReservedFrame(_)
        | NetError::Config(_)
        | NetError::Timeout => true,
    }
}

/// Reads until the connection ends, for whatever reason.
fn run_reader(session: &Session, stream: &TcpStream, epoch: Epoch) {
    let mut reader = BufReader::new(Heard { stream, session });
    let error = loop {
        let result = read_frame(&mut reader, MAX_FRAME).and_then(|frame| match frame.kind {
            FrameKind::Heartbeat => Ok(()),
            FrameKind::LinkAck => {
                let ack: LinkAck = decode_body(&frame.body)?;
                session.on_ack(ack.seq)
            }
            FrameKind::LinkHello => Err(NetError::Proto(ProtoError::Decode(
                "second LinkHello on a connection".to_string(),
            ))),
            FrameKind::Envelope | FrameKind::ClientBatch | FrameKind::ClientInput => {
                let wire_len = HEADER_LEN + frame.body.len();
                session.deliver(epoch, frame, wire_len)
            }
        });
        if let Err(error) = result {
            break error;
        }
    };
    if is_fatal(&error) {
        session.fail(error);
    }
    session.reader_done(epoch);
}

pub(super) fn run_writer(session: &Session) {
    while let Some(write) = session.next_write() {
        let control;
        let bytes: &[u8] = match &write.what {
            WriteKind::Data(frame) => frame,
            WriteKind::Ack(seq) => {
                match encode_control(FrameKind::LinkAck, &LinkAck { seq: *seq }) {
                    Ok(wire) => control = wire,
                    Err(error) => return session.fail(error),
                }
                &control
            }
            WriteKind::Heartbeat => {
                let mut wire = Vec::new();
                encode_frame(FrameKind::Heartbeat, &[], &mut wire);
                control = wire;
                &control
            }
        };
        match (&*write.stream).write_all(bytes) {
            Ok(()) => session.count_sent(bytes.len()),
            Err(_) => session.connection_lost(write.epoch),
        }
    }
}

fn configure(stream: &TcpStream, cfg: &TcpConfig) -> Result<(), NetError> {
    stream.set_nodelay(true)?;
    stream.set_read_timeout(Some(cfg.connect_timeout))?;
    stream.set_write_timeout(Some(cfg.silence_timeout))?;
    Ok(())
}

/// One connection from dial to end. `Ok` means the link was established in between.
fn dial_once(session: &Session, target: &HostPort) -> Result<(), NetError> {
    let stream = TcpStream::connect_timeout(&target.resolve()?, session.cfg.connect_timeout)?;
    configure(&stream, &session.cfg)?;
    let received = session.received();
    let hello = LinkHello {
        from: session.me,
        last_received_seq: received,
    };
    (&stream).write_all(&encode_control(FrameKind::LinkHello, &hello)?)?;
    let answer: LinkHello = read_control(&mut &stream, FrameKind::LinkHello)?;
    if answer.from != session.peer {
        return Err(NetError::UnknownPeer(answer.from));
    }
    let confirm = LinkAck { seq: received };
    (&stream).write_all(&encode_control(FrameKind::LinkAck, &confirm)?)?;
    let stream = Arc::new(stream);
    let epoch = install(session, &stream, answer.last_received_seq)?;
    run_reader(session, &stream, epoch);
    Ok(())
}

/// Makes a greeted connection the link's current one; the caller must then read from it.
fn install(
    session: &Session,
    stream: &Arc<TcpStream>,
    peer_received: u64,
) -> Result<Epoch, NetError> {
    // A peer whose host vanished never closes the socket; silence is the only sign.
    stream.set_read_timeout(Some(session.cfg.silence_timeout))?;
    session
        .install(Arc::clone(stream), peer_received)
        .inspect_err(|error| {
            if is_fatal(error) {
                session.fail(error.clone());
            }
        })
}

pub(super) fn run_dialer(session: &Session, target: &HostPort) {
    let mut backoff = session.cfg.reconnect_min;
    while !session.is_over() {
        // Failed attempts are expected while the peer starts or restarts; `connect_all` reports
        // links that never come up.
        if dial_once(session, target).is_ok() {
            backoff = session.cfg.reconnect_min;
        }
        session.sleep(backoff);
        backoff = (backoff * 2).min(session.cfg.reconnect_max);
    }
}

fn accept_once(
    sessions: &[Arc<Session>],
    cfg: &TcpConfig,
    stream: TcpStream,
) -> Result<(), NetError> {
    stream.set_nonblocking(false)?;
    configure(&stream, cfg)?;
    let hello: LinkHello = read_control(&mut &stream, FrameKind::LinkHello)?;
    let session = sessions
        .iter()
        .find(|s| s.peer == hello.from)
        .ok_or(NetError::UnknownPeer(hello.from))?;

    let handover = session.begin_handover();
    let answer = LinkHello {
        from: session.me,
        last_received_seq: session.received(),
    };
    (&stream).write_all(&encode_control(FrameKind::LinkHello, &answer)?)?;
    let confirm: LinkAck = read_control(&mut &stream, FrameKind::LinkAck)?;
    if confirm.seq != hello.last_received_seq {
        return Err(NetError::Proto(ProtoError::Decode(
            "LinkAck does not confirm the LinkHello".to_string(),
        )));
    }
    let stream = Arc::new(stream);
    let epoch = install(session, &stream, hello.last_received_seq)?;
    drop(handover);
    run_reader(session, &stream, epoch);
    Ok(())
}

/// Accepts connections for every link that shares one listening port.
pub(super) struct Acceptor {
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl Acceptor {
    pub fn spawn(
        listener: TcpListener,
        sessions: Vec<Arc<Session>>,
        cfg: TcpConfig,
    ) -> Result<Self, NetError> {
        listener.set_nonblocking(true)?;
        let stop = Arc::new(AtomicBool::new(false));
        let stop_seen = Arc::clone(&stop);
        let thread = thread::spawn(move || accept_loop(&listener, &sessions, &cfg, &stop_seen));
        Ok(Self {
            stop,
            thread: Some(thread),
        })
    }
}

impl Drop for Acceptor {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        if let Some(thread) = self.thread.take() {
            join(thread);
        }
    }
}

fn accept_loop(
    listener: &TcpListener,
    sessions: &[Arc<Session>],
    cfg: &TcpConfig,
    stop: &AtomicBool,
) {
    // Per link: the live connection, its replacement, and greetings the dialer gave up on.
    let max_connections = 4 * sessions.len();
    let sessions: Arc<[Arc<Session>]> = sessions.into();
    let cfg = *cfg;
    let mut connections: Vec<JoinHandle<()>> = Vec::new();
    while !stop.load(Ordering::Acquire) {
        connections.retain(|c| !c.is_finished());
        match listener.accept() {
            // Over the limit the socket is dropped; a real peer dials again.
            Ok((stream, _)) if connections.len() < max_connections => {
                let sessions = Arc::clone(&sessions);
                connections.push(thread::spawn(move || {
                    // A failed greeting concerns the stranger or the retrying dialer, not us;
                    // fatal link errors are recorded in the session.
                    let _ = accept_once(&sessions, &cfg, stream);
                }));
            }
            Ok(_) => {}
            // Nothing waiting, or a transient error such as an aborted connection.
            Err(_) => thread::sleep(cfg.reconnect_min),
        }
    }
    connections.into_iter().for_each(join);
}

pub(super) fn join(thread: JoinHandle<()>) {
    if thread.join().is_err() && !thread::panicking() {
        panic!("a link thread panicked");
    }
}
