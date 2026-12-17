use super::{CardId, CisError, immediate, read_card_id_async};

const READY: u32 = 1 << 31;
const MEMORY_PRESENT: u32 = 1 << 27;
const FUNCTION_COUNT: u32 = 7 << 28;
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
    immediate(probe_async(
        async |cmd, arg| command(cmd, arg),
        async |ms| delay_ms(ms),
    ))
}

pub(crate) async fn send<E>(
    command: &mut impl AsyncFnMut(Command, u32) -> Result<u32, E>,
    cmd: Command,
    arg: u32,
) -> Result<u32, CommandError<E>> {
    use Command::*;
    let response = command(cmd, arg)
        .await
        .map_err(|source| CommandError::Host { cmd, arg, source })?;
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
}

// Function 0 only, RAW clear. Check R5 even for writes.
pub(crate) async fn f0<E>(
    command: &mut impl AsyncFnMut(Command, u32) -> Result<u32, E>,
    addr: u32,
    write: Option<u8>,
) -> Result<u8, CommandError<E>> {
    let arg = (addr << 9) | write.map_or(0, |byte| (1 << 31) | u32::from(byte));
    send(command, Command::Cmd52, arg).await.map(|r5| r5 as u8)
}

/// Same read-only enumeration as [`probe`], with asynchronous commands and delays.
/// The host supplies initial clocks and enforces a deadline for each command.
pub async fn probe_async<E>(
    mut command: impl AsyncFnMut(Command, u32) -> Result<u32, E>,
    mut delay_ms: impl AsyncFnMut(u32),
) -> Result<Card, ProbeError<E>> {
    use Command::*;
    let mut issue = async |cmd, arg| {
        send(&mut command, cmd, arg)
            .await
            .map_err(ProbeError::Command)
    };
    issue(Cmd0, 0).await?;
    delay_ms(1).await;
    let inquiry = issue(Cmd5, 0).await?;
    let functions = ((inquiry & FUNCTION_COUNT) >> 28) as u8;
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
        ocr = issue(Cmd5, voltage).await?;
        if ocr & READY != 0 {
            break;
        }
        delay_ms(10).await;
    }
    if ocr & READY == 0 {
        return Err(ProbeError::PowerUpTimeout(ocr));
    }
    // R4 has no CRC. Don't authorize later function writes on conflicting replies.
    if (ocr ^ inquiry) & (FUNCTION_COUNT | MEMORY_PRESENT) != 0 {
        return Err(ProbeError::UnsupportedCard(ocr));
    }
    let r6 = issue(Cmd3, 0).await?;
    let rca = (r6 >> 16) as u16;
    if rca == 0 {
        return Err(ProbeError::InvalidRca(r6));
    }
    issue(Cmd7, u32::from(rca) << 16).await?;

    let id = read_card_id_async(async |addr| f0(&mut command, addr, None).await)
        .await
        .map_err(ProbeError::Cis)?;
    Ok(Card {
        ocr,
        functions,
        rca,
        id,
    })
}
