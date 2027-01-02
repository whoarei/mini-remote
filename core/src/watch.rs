//! A one-use viewer receives its ticket only through a confirmed conversation.
//! The published monitor always appears as #1. Input has no wire permission.
use crate::{
    signaling::{handshake_timeout, Signal},
    Display, Msg,
};
use anyhow::{ensure, Result};
use std::{
    net::{Ipv4Addr, TcpStream},
    time::Duration,
};

pub const PORT: u16 = 47323;
pub fn token() -> String {
    hex::encode(rand::random::<[u8; 32]>())
}
#[derive(serde::Deserialize, serde::Serialize, Clone)]
#[serde(deny_unknown_fields)]
pub struct Source {
    pub expected: String,
    pub binding: String,
    pub invite: String,
    pub display: u32,
}
impl Source {
    fn proof(&self) -> Result<crate::signaling::Proof> {
        ensure!(
            crate::identity::valid(&self.expected)
                && self.binding.len() == 64
                && self.invite.len() == 32
                && (1..=16).contains(&self.display)
        );
        let mut context = b"watch/1/".to_vec();
        context.extend(hex::decode(&self.binding)?);
        context.extend(hex::decode(&self.invite)?);
        context.extend(self.display.to_be_bytes());
        Ok(crate::signaling::Proof {
            context,
            expected: self.expected.clone(),
        })
    }
}
pub fn accept(
    stream: TcpStream,
    ticket: &str,
    screen: Display,
    source: Option<&Source>,
) -> Result<Signal> {
    ensure!(source.is_none_or(|s| s.display == screen.id));
    let mut signal = exchange(stream, ticket, true, source)?;
    signal.screen = Some(screen);
    Ok(signal)
}
pub fn connect(
    ip: Ipv4Addr,
    ticket: &str,
    source: Option<&Source>,
) -> Result<(Signal, Ipv4Addr, Ipv4Addr)> {
    ensure!(
        crate::signaling::direct::allowed(ip) && !crate::desktop::local().addresses.contains(&ip)
    );
    let stream = TcpStream::connect_timeout(&(ip, PORT).into(), Duration::from_secs(5))?;
    let std::net::IpAddr::V4(local) = stream.local_addr()?.ip() else {
        anyhow::bail!("IPv4 required")
    };
    Ok((exchange(stream, ticket, false, source)?, local, ip))
}
fn exchange(
    stream: TcpStream,
    ticket: &str,
    server: bool,
    source: Option<&Source>,
) -> Result<Signal> {
    ensure!(crate::access::valid_key(ticket));
    handshake_timeout(&stream)?;
    let mut signal = Signal::confirm_for(
        stream,
        &hex::decode(ticket)?,
        server,
        false,
        source.map(Source::proof).transpose()?,
    )?;
    signal.view_only = true;
    Ok(signal)
}
pub fn allowed(m: &Msg) -> bool {
    matches!(
        m,
        Msg::View { id: 1, .. }
            | Msg::Ack { .. }
            | Msg::Ping { .. }
            | Msg::Stop
            | Msg::Feedback { .. }
            | Msg::Capabilities { .. }
            | Msg::Fallback { .. }
    )
}
pub fn project(layout: &[Display], screen: &Display) -> Result<Display> {
    ensure!(layout.contains(screen) && screen.id > 0, "screen changed");
    Ok(Display {
        id: 1,
        x: 0,
        y: 0,
        primary: true,
        ..screen.clone()
    })
}
#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Quality, TextOp};
    #[test]
    fn only_the_shared_monitor_and_transport_controls() {
        let view = |id| Msg::View {
            id,
            quality: Quality::High,
            video: None,
        };
        assert!(allowed(&view(1)) && allowed(&Msg::Stop));
        for m in [
            view(0),
            view(2),
            Msg::Key {
                lease: None,
                epoch: 1,
                id: 1,
                scan: 2,
                down: true,
            },
            Msg::Select { epoch: 1, id: 1 },
            Msg::Mouse {
                lease: None,
                epoch: 1,
                id: 1,
                x: 1,
                y: 2,
                seq: 1,
                button: 1,
                down: true,
            },
            Msg::AudioSelect {
                mode: "auto".into(),
                volume: 100,
            },
            Msg::Release,
            Msg::InputRequest {
                epoch: 1,
                version: 1,
                action: crate::control::Action::Take,
            },
        ] {
            assert!(!allowed(&m));
        }
        for op in [
            TextOp::Input,
            TextOp::Push,
            TextOp::Pull,
            TextOp::Copy,
            TextOp::Paste,
        ] {
            assert!(!allowed(&Msg::Text {
                lease: None,
                epoch: 1,
                id: 1,
                request: 1,
                op,
                files: None,
                value: "secret".into()
            }));
        }
        let screen = Display {
            id: 2,
            x: 1920,
            y: 0,
            w: 1024,
            h: 768,
            primary: false,
        };
        let hidden = project(std::slice::from_ref(&screen), &screen).unwrap();
        assert_eq!((hidden.id, hidden.x, hidden.w), (1, 0, 1024));
        assert!(project(&[hidden], &screen).is_err());
    }
    #[test]
    fn ticket_is_required() {
        for valid in [false, true] {
            let server = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            let addr = server.local_addr().unwrap();
            let secret = token();
            let key = if valid { secret.clone() } else { token() };
            let t = std::thread::spawn(move || {
                exchange(server.accept().unwrap().0, &secret, true, None).is_ok()
            });
            assert_eq!(
                exchange(TcpStream::connect(addr).unwrap(), &key, false, None).is_ok(),
                valid
            );
            assert_eq!(t.join().unwrap(), valid);
        }
    }
}
