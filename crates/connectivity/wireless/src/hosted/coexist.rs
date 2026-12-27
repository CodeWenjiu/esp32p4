//! Interleave a passive BLE scan with station traffic on one Hosted endpoint.
//! A step consumes at most one RX frame and issues at most one control command.
use super::{
    Error, Frame, HCI, SERIAL, STA,
    rpc::{self, Bluetooth, Message},
    scan::{Advertisement, advertisements},
};

pub enum Wifi<'a> {
    Idle,
    Ethernet(&'a [u8]),
    Disconnected,
}

pub enum Action {
    Wait,
    Feature(Bluetooth),
    Hci(&'static [u8]),
    Complete(Result<u32, Failure>),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Failure {
    Rpc(u32),
    Hci(u8),
    Timeout,
    Report,
}

// Reset, classic event mask (LE Meta), LE mask (advertising reports), passive
// scan parameters, scan enable with duplicate filtering, and scan disable.
const SETUP: [&[u8]; 5] = [
    &[3, 12, 0],
    &[1, 12, 8, 0xff, 0xff, 0xff, 0xff, 0xff, 0x1f, 0, 0x20],
    &[1, 32, 8, 2, 0, 0, 0, 0, 0, 0, 0],
    &[11, 32, 7, 0, 0x40, 0, 0x30, 0, 0, 0],
    &[12, 32, 2, 1, 1],
];
const STOP: &[u8] = &[12, 32, 2, 0, 0];

#[derive(Clone, Copy, Default)]
enum Phase {
    #[default]
    Idle,
    Init,
    Enable,
    Setup(usize),
    Listen,
    Stop,
    Disable,
    Deinit,
}

#[derive(Default)]
pub struct Scanner {
    phase: Phase,
    deadline: Option<u64>,
    result: Option<Failure>,
    reports: u32,
}

impl Scanner {
    pub fn active(&self) -> bool {
        !matches!(self.phase, Phase::Idle)
    }

    pub fn start(&mut self) {
        if !self.active() {
            *self = Self {
                phase: Phase::Init,
                ..Self::default()
            };
        }
    }

    /// `uid` is shared with the other RPCs on this link. Do not issue another
    /// control RPC until Complete. Ethernet traffic needs no RPC slot.
    pub fn step<'a>(
        &mut self,
        now_ms: u64,
        uid: &mut u32,
        frame: Option<Frame<'a>>,
        found: impl FnMut(Advertisement<'_>),
    ) -> Result<(Wifi<'a>, Action), Error> {
        let mut wifi = Wifi::Idle;
        let mut ack = None;
        match frame {
            Some(Frame {
                interface: STA,
                payload,
            }) => wifi = Wifi::Ethernet(payload),
            Some(Frame {
                interface: SERIAL,
                payload,
            }) => {
                let msg = Message::parse(payload)?;
                if msg.id == rpc::DISCONNECTED {
                    wifi = Wifi::Disconnected;
                } else if msg.id == rpc::FEATURE + 0x100
                    && msg.uid == *uid
                    && matches!(
                        self.phase,
                        Phase::Init | Phase::Enable | Phase::Disable | Phase::Deinit
                    )
                {
                    ack = Some(match msg.fields.number(1) {
                        Ok(0) => Ok(()),
                        Ok(status) => Err(Failure::Rpc(status)),
                        Err(_) => Err(Failure::Report),
                    });
                }
            }
            Some(Frame {
                interface: HCI,
                payload,
            }) => {
                let event = payload.strip_prefix(&[4]).unwrap_or(payload);
                if matches!(self.phase, Phase::Listen) {
                    match advertisements(payload, found) {
                        Ok(n) => self.reports = self.reports.saturating_add(u32::from(n)),
                        Err(_) => ack = Some(Err(Failure::Report)),
                    }
                } else if let [14, 4, _, lo, hi, status] = event
                    && let Some(cmd) = self.hci()
                    && cmd[..2] == [*lo, *hi]
                {
                    ack = Some(if *status == 0 {
                        Ok(())
                    } else {
                        Err(Failure::Hci(*status))
                    });
                }
            }
            _ => (),
        }
        Ok((wifi, self.advance(now_ms, uid, ack)))
    }

    fn hci(&self) -> Option<&'static [u8]> {
        match self.phase {
            Phase::Setup(i) => Some(SETUP[i]),
            Phase::Stop => Some(STOP),
            _ => None,
        }
    }

    fn advance(&mut self, now: u64, uid: &mut u32, ack: Option<Result<(), Failure>>) -> Action {
        use Phase::*;
        if let Some(deadline) = self.deadline {
            let status = match ack {
                Some(status) => status,
                None if now < deadline => return Action::Wait,
                None if matches!(self.phase, Listen) => Ok(()),
                None => Err(Failure::Timeout),
            };
            if let Err(error) = status {
                self.result.get_or_insert(error);
            }
            // Never skip teardown of an enabled controller after an HCI error.
            self.phase = match self.phase {
                Init if status.is_err() => Idle,
                Init => Enable,
                Enable if status.is_err() => Deinit,
                Enable => Setup(0),
                Setup(_) if status.is_err() => Disable,
                Setup(i) if i + 1 < SETUP.len() => Setup(i + 1),
                Setup(_) => Listen,
                Listen => Stop,
                Stop => Disable,
                Disable => Deinit,
                Deinit | Idle => Idle,
            };
            if matches!(self.phase, Idle) {
                self.deadline = None;
                return Action::Complete(self.result.map_or(Ok(self.reports), Err));
            }
        }
        if let Some(cmd) = self.hci() {
            self.deadline = Some(now + 2000);
            return Action::Hci(cmd);
        }
        let command = match self.phase {
            Init => Bluetooth::Init,
            Enable => Bluetooth::Enable,
            Disable => Bluetooth::Disable,
            Deinit => Bluetooth::Deinit,
            Listen => {
                self.deadline = Some(now + 2000);
                return Action::Wait;
            }
            Idle => return Action::Wait,
            Setup(_) | Stop => unreachable!(),
        };
        self.deadline = Some(now + 3000);
        *uid = uid.wrapping_add(1);
        Action::Feature(command)
    }
}
