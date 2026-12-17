use super::{CardId, CisError, read_card_id};

const READY: u32 = 1 << 31;
const MEMORY_PRESENT: u32 = 1 << 27;
const OCR_3V3: u32 = (1 << 20) | (1 << 21); // 3.2–3.3 V and 3.3–3.4 V

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum Command {
    Cmd0 = 0,
    Cmd3 = 3,
    Cmd5 = 5,
    Cmd7 = 7,
    Cmd52 = 52,
}

#[derive(Debug, PartialEq, Eq)]
pub enum CommandError<E> {
    Host {
        cmd: Command,
        arg: u32,
        source: E,
    },
    Status {
        cmd: Command,
        arg: u32,
        response: u32,
    },
}

#[derive(Debug, PartialEq, Eq)]
pub enum ProbeError<E> {
    Command(CommandError<E>),
    UnsupportedCard(u32),
    IncompatibleVoltage(u32),
    PowerUpTimeout(u32),
    InvalidRca(u32),
    Cis(CisError<CommandError<E>>),
}

#[derive(Debug, PartialEq, Eq)]
pub struct Card {
    pub ocr: u32,
    pub functions: u8,
    pub rca: u16,
    pub id: Option<CardId>,
}

/// Enumerate a single 3.3 V, I/O-only card after the host has supplied the
/// initial clocks. The transport returns the short response payload (or 0
/// for CMD0), with a bounded timeout per command. Never writes via CMD52.
pub fn probe<E>(
    mut command: impl FnMut(Command, u32) -> Result<u32, E>,
    mut delay_ms: impl FnMut(u32),
) -> Result<Card, ProbeError<E>> {
    use Command::*;
    let mut send = |cmd, arg| {
        let response =
            command(cmd, arg).map_err(|source| CommandError::Host { cmd, arg, source })?;
        let errors = match cmd {
            Cmd0 | Cmd5 => 0,    // No response / R4 operating conditions
            Cmd3 => 0xe000,      // R6 CRC, illegal command, general error
            Cmd7 => 0xfdff_e008, // R1 card status, excluding state and ready bits
            Cmd52 => 0xcb00,     // R5, excluding current state and returned byte
        };
        if response & errors != 0 {
            return Err(CommandError::Status { cmd, arg, response });
        }
        Ok(response)
    };

    send(Cmd0, 0).map_err(ProbeError::Command)?;
    delay_ms(1);
    let inquiry = send(Cmd5, 0).map_err(ProbeError::Command)?;
    let functions = ((inquiry >> 28) & 7) as u8;
    if functions == 0 || inquiry & MEMORY_PRESENT != 0 {
        return Err(ProbeError::UnsupportedCard(inquiry));
    }
    let voltage = inquiry & OCR_3V3;
    if voltage == 0 {
        return Err(ProbeError::IncompatibleVoltage(inquiry));
    }

    // CMD5(0) only queries capabilities. Supply a non-empty window to power up.
    let mut ocr = 0;
    for _ in 0..100 {
        ocr = send(Cmd5, voltage).map_err(ProbeError::Command)?;
        if ocr & READY != 0 {
            break;
        }
        delay_ms(10);
    }
    if ocr & READY == 0 {
        return Err(ProbeError::PowerUpTimeout(ocr));
    }
    let r6 = send(Cmd3, 0).map_err(ProbeError::Command)?;
    let rca = (r6 >> 16) as u16;
    if rca == 0 {
        return Err(ProbeError::InvalidRca(r6));
    }
    send(Cmd7, u32::from(rca) << 16).map_err(ProbeError::Command)?;

    // CMD52: R/W = 0, function = 0, address in bits 25:9.
    let id =
        read_card_id(|addr| send(Cmd52, addr << 9).map(|r5| r5 as u8)).map_err(ProbeError::Cis)?;
    Ok(Card {
        ocr,
        functions,
        rca,
        id,
    })
}
