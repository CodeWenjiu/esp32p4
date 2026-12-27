use super::*;
use core::{
    array::from_fn,
    future::poll_fn,
    pin::pin,
    task::{Context, Poll, Waker},
};

// Ok(bytes) is a read (empty means bus error); Err(value) expects a write.
type Reply<'a> = Result<&'a [u8], u8>;

struct Bus<'a>(&'a [(u16, Reply<'a>)]);

impl<'a> Bus<'a> {
    async fn next(&mut self, reg: u16) -> Reply<'a> {
        let slice = self.0;
        let (&(expected, reply), rest) = slice.split_first().expect("unexpected transaction");
        self.0 = rest;
        assert_eq!(reg, expected);
        let mut pending = true;
        poll_fn(|cx| {
            if core::mem::take(&mut pending) {
                cx.waker().wake_by_ref();
                Poll::Pending
            } else {
                Poll::Ready(())
            }
        })
        .await;
        reply
    }
}

impl Registers for Bus<'_> {
    type Error = &'static str;

    async fn read(&mut self, reg: u16, bytes: &mut [u8]) -> Result<(), &'static str> {
        match self.next(reg).await {
            Ok([]) => Err("bus"),
            Ok(data) => {
                assert_eq!(data.len(), bytes.len());
                bytes.copy_from_slice(data);
                Ok(())
            }
            Err(_) => panic!("expected a read"),
        }
    }

    async fn write(&mut self, reg: u16, value: u8) -> Result<(), &'static str> {
        match self.next(reg).await {
            Err(expected) if value == expected => Ok(()),
            Ok([]) => Err("bus"),
            _ => panic!("unexpected write"),
        }
    }
}

fn check(steps: &[(u16, Reply<'_>)], expected: Result<Report, &'static str>) {
    let mut touch = Gt911::new(Bus(steps));
    let mut cx = Context::from_waker(Waker::noop());
    let mut read = pin!(Controller::read(&mut touch));
    for _ in 0..steps.len() {
        assert_eq!(read.as_mut().poll(&mut cx), Poll::Pending);
    }
    assert_eq!(read.as_mut().poll(&mut cx), Poll::Ready(expected));
}

#[test]
fn unchanged_and_released() {
    check(&[(STATUS, Ok(&[0]))], Ok(Report::Unchanged));
    check(
        &[(STATUS, Ok(&[0x80])), (STATUS, Err(0))],
        Ok(Report::Released),
    );
}

#[test]
fn single_and_five_points() {
    check(
        &[
            (STATUS, Ok(&[0x81])),
            (POINTS, Ok(&[0xf9, 0x34, 0x12, 0xcd, 0xab, 0, 0, 0])),
            (STATUS, Err(0)),
        ],
        Ok(Report::Single {
            id: 9,
            x: 0x1234,
            y: 0xabcd,
        }),
    );
    let points: [Point; MAX] = from_fn(|i| Point::new(i as u8, 10 + i as u16, 20 + i as u16));
    let records = points.map(|p| [p.id, p.x as u8, 0, p.y as u8, 0, 0, 0, 0]);
    let all = records.as_flattened();
    check(
        &[
            (STATUS, Ok(&[0x85])),
            (POINTS, Ok(&all[..4 * RECORD])),
            (POINTS + 32, Ok(&all[4 * RECORD..])),
            (STATUS, Err(0)),
        ],
        Ok(Report::Contacts(Contacts::new(&points).unwrap())),
    );
}

#[test]
fn errors_do_not_fake_release() {
    check(&[(STATUS, Ok(&[]))], Err("bus"));
    check(&[(STATUS, Ok(&[0x80])), (STATUS, Ok(&[]))], Err("bus"));
    check(
        &[
            (STATUS, Ok(&[0x85])),
            (POINTS, Ok(&[0; 4 * RECORD])),
            (POINTS + 32, Ok(&[])),
        ],
        Err("bus"),
    );
}
