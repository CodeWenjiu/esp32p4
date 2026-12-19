use wireless::sdio::{
    Card, CardId, CisError,
    Command::{self, *},
    CommandError, ProbeError, blocking_probe, blocking_read_card_id, probe, read_card_id,
};

#[path = "common/pending.rs"]
mod pending;
use pending::{drive_until_ready, yield_once};

// Two I/O functions, 2.7–3.6 V supported, not ready yet.
const OCR: u32 = 0x20ff_8000;
const WINDOW: u32 = 0x0030_0000;
const READY: u32 = OCR | (1 << 31);
const COMMANDS: [(Command, u32, u32); 6] = [
    (Cmd0, 0, 0),
    (Cmd5, 0, OCR),
    (Cmd5, WINDOW, OCR),
    (Cmd5, WINDOW, READY),
    (Cmd3, 0, 0x1234_0500),
    (Cmd7, 0x1234_0000, 0x700),
];
const READS: [(u32, u32); 9] = [
    (9, 0),
    (10, 0x10),
    (11, 0),
    (0x1000, 0x20),
    (0x1001, 4),
    (0x1002, 0x34),
    (0x1003, 0x12),
    (0x1004, 0xcd),
    (0x1005, 0xab),
];
const CARD: Card = Card {
    ocr: READY,
    functions: 2,
    rca: 0x1234,
    id: Some(CardId {
        manufacturer: 0x1234,
        product: 0xabcd,
    }),
};

#[test]
fn blocking_and_async_probe_enumerate_then_read_only_function_zero() {
    // R5 current-state bits are not errors. Both paths must exhaust the same script.
    let script = COMMANDS
        .into_iter()
        .chain(READS.map(|(addr, byte)| (Cmd52, addr << 9, 0x1000 | byte)));
    for asynchronous in [false, true] {
        let mut steps = script.clone();
        let mut delays = Vec::new();
        let mut respond = |cmd, arg| {
            let (expected, argument, response) = steps.next().expect("unexpected command");
            assert_eq!((cmd, arg), (expected, argument));
            Ok::<_, ()>(response)
        };
        let card = if asynchronous {
            let mut command = async |cmd, arg| {
                yield_once().await;
                respond(cmd, arg)
            };
            let (result, pending) = drive_until_ready(probe(&mut command, async |ms| {
                yield_once().await;
                delays.push(ms);
            }));
            assert_eq!(pending, COMMANDS.len() + READS.len() + 2);
            result
        } else {
            blocking_probe(respond, |ms| delays.push(ms))
        };
        assert_eq!(card, Ok(CARD));
        assert_eq!(steps.next(), None);
        assert_eq!(delays, [1, 10]);
    }
}

#[test]
fn blocking_and_async_read_card_id_are_equivalent() {
    for (fail, expected) in [
        (None, Ok(CARD.id)),
        (Some(0x1001), Err(CisError::Bus(0x1001))),
    ] {
        let read = |addr| {
            READS
                .iter()
                .find(|&&(address, _)| address == addr && Some(addr) != fail)
                .map(|&(_, byte)| byte as u8)
                .ok_or(addr)
        };
        let mut blocking_calls = Vec::new();
        let blocking = blocking_read_card_id(|addr| {
            blocking_calls.push(addr);
            read(addr)
        });
        assert_eq!(blocking, expected);

        let mut async_calls = Vec::new();
        let (async_result, pending) =
            drive_until_ready(read_card_id(async |addr: u32| -> Result<u8, u32> {
                yield_once().await;
                async_calls.push(addr);
                read(addr)
            }));
        assert_eq!(pending, blocking_calls.len());
        assert_eq!(async_result, expected);
        assert_eq!(blocking_calls, async_calls);
        assert!(!blocking_calls.is_empty());
    }
}

#[test]
fn rejects_non_io_combo_and_incompatible_voltage_before_power_up() {
    for (ocr, error) in [
        (WINDOW, ProbeError::UnsupportedCard(WINDOW)),
        (0x18ff_8000, ProbeError::UnsupportedCard(0x18ff_8000)),
        (0x1000_0080, ProbeError::IncompatibleVoltage(0x1000_0080)),
    ] {
        let result = blocking_probe(
            |cmd, arg| match (cmd, arg) {
                (Cmd0, 0) => Ok::<_, ()>(0),
                (Cmd5, 0) => Ok(ocr),
                _ => panic!("unexpected command: {cmd:?}"),
            },
            |_| {},
        );
        assert_eq!(result, Err(error));
    }
}

#[test]
fn rejects_conflicting_function_count_or_memory_bit_before_selection() {
    for ready in [0x90ff_8000, READY | (1 << 27)] {
        let result = blocking_probe(
            |cmd, arg| match (cmd, arg) {
                (Cmd0, 0) => Ok::<_, ()>(0),
                (Cmd5, 0) => Ok(OCR),
                (Cmd5, WINDOW) => Ok(ready),
                _ => panic!("unexpected command: {cmd:?}"),
            },
            |_| {},
        );
        assert_eq!(result, Err(ProbeError::UnsupportedCard(ready)));
    }
}

#[test]
fn power_up_is_bounded() {
    let mut polls = 0;
    let result = blocking_probe(
        |cmd, arg| {
            if (cmd, arg) == (Cmd5, WINDOW) {
                polls += 1;
                assert!(polls <= 100);
            }
            Ok::<_, ()>(OCR)
        },
        |_| {},
    );
    assert_eq!(result, Err(ProbeError::PowerUpTimeout(OCR)));
    assert_eq!(polls, 100);
}

#[test]
fn reports_command_and_argument_on_host_timeout() {
    let result = blocking_probe(
        |cmd, _| if cmd == Cmd0 { Ok(0) } else { Err("timeout") },
        |_| {},
    );
    assert_eq!(
        result,
        Err(ProbeError::Command(CommandError::Host {
            cmd: Cmd5,
            arg: 0,
            source: "timeout",
        }))
    );
}

#[test]
fn rejects_zero_rca_and_card_status_errors() {
    fn run(r6: u32, r1: u32) -> Result<Card, ProbeError<()>> {
        blocking_probe(
            |cmd, _| {
                Ok(match cmd {
                    Cmd0 => 0,
                    Cmd5 => READY,
                    Cmd3 => r6,
                    Cmd7 => r1,
                    Cmd52 => 0x0800,
                })
            },
            |_| {},
        )
    }
    assert_eq!(run(0, 0), Err(ProbeError::InvalidRca(0)));
    assert!(matches!(
        run(0x0001_4000, 0),
        Err(ProbeError::Command(CommandError::Status { cmd: Cmd3, .. }))
    ));
    assert!(matches!(
        run(0x0001_0000, 1 << 22),
        Err(ProbeError::Command(CommandError::Status { cmd: Cmd7, .. }))
    ));
    assert!(matches!(
        run(0x0001_0000, 0),
        Err(ProbeError::Cis(CisError::Bus(CommandError::Status {
            cmd: Cmd52,
            ..
        })))
    ));
}
