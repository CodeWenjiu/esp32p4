extern crate std;

use super::*;
use core::{
    future::poll_fn,
    pin::pin,
    task::{Context, Poll as TaskPoll, Waker},
};
use std::{
    collections::VecDeque,
    string::{String, ToString},
    vec::Vec,
};

const LOGIN: &str =
    r#"{"STATUS":"0","result":{"id":"12345","sessionId":"0123456789abcdef0123456789abcdef"}}"#;
const SCHEDULE: &str = r#"{"STATUS":"0","result":[{"id":"7","classBeginTime":"2026-03-25 10:25:00","classEndTime":"2026-03-25 11:10:00","signStatus":"0"}]}"#;
const SIGNED: &str = r#"{"STATUS":"0","result":[{"id":"7","classBeginTime":"2026-03-25 10:25:00","classEndTime":"2026-03-25 11:10:00","signStatus":"1"}]}"#;
const STAMP: &str = r#"{"STATUS":"0","timestamp":1774405503000}"#;
const CONFIRMED: &str = r#"{"STATUS":"0","result":{"stuSignStatus":"1"}}"#;
type Reply = Result<&'static str, TransportError>;

fn at(elapsed: u32) -> Time {
    Time::new(20_537, 37_500 + elapsed, elapsed.into()).unwrap()
}

fn fake() -> Credentials<'static> {
    Credentials {
        username: "A B",
        password: "q+&%=你好",
    }
}

#[derive(Default)]
struct Mock {
    replies: VecDeque<Reply>,
    requests: Vec<String>,
    deadlines: Vec<u32>,
}

impl Transport for Mock {
    async fn exchange(
        &mut self,
        request: &[u8],
        response: &mut [u8],
    ) -> Result<usize, TransportError> {
        self.requests
            .push(core::str::from_utf8(request).unwrap().to_string());
        let mut yielded = false;
        poll_fn(|cx| {
            if yielded {
                return TaskPoll::Ready(());
            }
            yielded = true;
            cx.waker().wake_by_ref();
            TaskPoll::Pending
        })
        .await;
        let body = self.replies.pop_front().expect("unexpected request")?;
        response[..body.len()].copy_from_slice(body.as_bytes());
        Ok(body.len())
    }

    async fn exchange_before(
        &mut self,
        request: &[u8],
        response: &mut [u8],
        timeout_s: u32,
    ) -> Result<usize, TransportError> {
        self.deadlines.push(timeout_s);
        self.exchange(request, response).await
    }
}

fn run<F: Future>(future: F) -> F::Output {
    let mut future = pin!(future);
    let mut cx = Context::from_waker(Waker::noop());
    for _ in 0..4 {
        if let TaskPoll::Ready(result) = future.as_mut().poll(&mut cx) {
            return result;
        }
    }
    panic!("too many exchanges");
}

#[derive(Default)]
struct Driver {
    service: Service<4>,
    mock: Mock,
}

impl Driver {
    fn step(&mut self, elapsed: u32, replies: &[Reply]) -> Step {
        self.mock.replies.extend(replies);
        let mut request = [0; 2048];
        let mut response = [0; 2048];
        let result =
            run(self
                .service
                .step(&mut self.mock, fake(), &mut request, &mut response, || {
                    Some(at(elapsed))
                }));
        assert!(self.mock.replies.is_empty());
        assert_eq!(request, [0; 2048]);
        assert_eq!(response, [0; 2048]);
        result
    }

    fn ready() -> Self {
        let mut driver = Self::default();
        assert_eq!(driver.step(0, &[Ok(LOGIN)]), Step::LoggedIn);
        assert_eq!(
            driver.step(0, &[Ok(SCHEDULE)]),
            Step::Refreshed {
                total: 1,
                confirmed: 0
            }
        );
        driver
    }
}

#[test]
fn full_round_encodes_the_original_wire_protocol_and_reuses_the_session() {
    let mut driver = Driver::ready();
    assert_eq!(driver.step(0, &[Ok(STAMP), Ok(CONFIRMED)]), Step::Confirmed);
    assert_eq!(driver.step(1, &[]), Step::Wait(3599));
    assert_eq!(driver.mock.requests.len(), 4);
    let requests = &driver.mock.requests;
    for request in requests {
        assert!(request.contains(" HTTP/1.1\r\nHost: iclass.ucas.edu.cn:8181\r\n"));
        assert!(request.contains("\r\nConnection: close\r\nAccept-Encoding: identity\r\n"));
    }
    let (headers, body) = requests[0].split_once("\r\n\r\n").unwrap();
    assert!(headers.starts_with("POST /app/user/login.action "));
    assert!(headers.contains("\r\nContent-Type: application/x-www-form-urlencoded\r\n"));
    assert_eq!(
        headers.rsplit_once(": ").unwrap().1.parse::<usize>(),
        Ok(body.len())
    );
    assert!(body.starts_with("phone=A+B&password=q%2B%26%25%3D%E4%BD%A0%E5%A5%BD&verificationType=1&verificationUrl=http%3A%2F%2F"));
    assert!(body.ends_with("%26lx%3D%24%7B2%7D&userLevel=1"));
    assert!(
        requests[1]
            .starts_with("GET /app/course/get_stu_course_sched.action?id=12345&dateStr=20260325 ")
    );
    assert!(requests[2].starts_with("POST /app/common/get_timestamp.do?id="));
    assert!(requests[2].ends_with("Content-Length: 0\r\n\r\n"));
    assert!(!requests[2].contains("sessionId:"));
    assert!(requests[3].starts_with(
        "GET /app/course/stu_scan_sign.action?courseSchedId=7&timestamp=1774405500000&id=12345 "
    ));
    for i in [1, 3] {
        assert!(requests[i].ends_with("sessionId: 0123456789abcdef0123456789abcdef\r\n\r\n"));
    }
    assert_eq!(driver.mock.deadlines, [30]);
}

#[test]
fn login_preserves_an_opaque_token_and_rejects_header_separators() {
    let mut driver = Driver::default();
    let body =
        r#"{"STATUS":"0","result":{"id":"12345","sessionId":"0123456789ABCDEFghijklMNOPQRST-_"}}"#;
    assert_eq!(driver.step(0, &[Ok(body)]), Step::LoggedIn);
    assert!(matches!(
        driver.step(0, &[Ok(SCHEDULE)]),
        Step::Refreshed { .. }
    ));
    assert!(
        driver.mock.requests[1].ends_with("sessionId: 0123456789ABCDEFghijklMNOPQRST-_\r\n\r\n")
    );
    for token in [
        "0123456789ABCDEFghijklMNOPQRST X",
        "0123456789ABCDEFghijklMNOPQRST\r\n",
        "0123456789ABCDEFghijklMNOPQRST:X",
        r"0123456789ABCDEFghijklMNOPQRST\n",
    ] {
        assert_eq!(token.len(), 32);
        let mutated = body.replace("0123456789ABCDEFghijklMNOPQRST-_", token);
        assert!(matches!(
            wire::login(mutated.as_bytes()),
            Err(Error::InvalidResponse)
        ));
    }
}

#[test]
fn variable_session_ids_survive_both_authenticated_requests_without_padding() {
    let id = "a".repeat(64);
    for token in [
        "x".to_string(),
        "short".to_string(),
        "0123456789abcdef".repeat(2),
        "01234567-89ab-cdef-0123-456789abcdef".to_string(),
        "abc+DE/fgh==.route_1~".to_string(),
        "Az".repeat(SESSION_ID_MAX / 2),
    ] {
        let body =
            std::format!(r#"{{"STATUS":"0","result":{{"id":"{id}","sessionId":"{token}"}}}}"#);
        let session = wire::login(body.as_bytes()).unwrap();
        for message in [
            Message::Schedule(&session, 20_537),
            Message::Submit(&session, u32::MAX, u64::MAX),
        ] {
            let mut request = [0xaa; 2048];
            let n = wire::encode(&mut request, message).unwrap();
            let sent = core::str::from_utf8(&request[..n]).unwrap();
            assert!(sent.ends_with(&std::format!("\r\nsessionId: {token}\r\n\r\n")));
            assert_eq!(sent.matches("sessionId: ").count(), 1);
            assert!(!sent.contains('\0'));
        }
    }
}

#[test]
fn oversized_and_invalid_session_ids_are_never_truncated_or_sent() {
    let too_long = "X".repeat(SESSION_ID_MAX + 1);
    assert_eq!(validate_session_id(&too_long), Err(SessionIdError::TooLong));
    assert_eq!(validate_session_id(""), Err(SessionIdError::Empty));
    for token in [
        &too_long[..],
        "",
        "\t",
        "abc;def",
        "no space",
        "中文",
        "abc\u{7f}",
        "a\0b",
    ] {
        let body = LOGIN.replace("0123456789abcdef0123456789abcdef", token);
        assert!(matches!(
            wire::login(body.as_bytes()),
            Err(Error::InvalidResponse)
        ));
    }
}

#[test]
fn schedule_check_verifies_the_session_once_and_never_submits() {
    let login = r#"{"STATUS":"0","result":{"id":"12345","sessionId":"token.node1"}}"#;
    let rejected = r#"{"STATUS":"3"}"#;
    let duplicate = r#"{"STATUS":"0","result":[
        {"id":"7","classBeginTime":"2026-03-25 10:25:00","classEndTime":"2026-03-25 11:10:00","signStatus":"0"},
        {"id":"7","classBeginTime":"2026-03-25 11:20:00","classEndTime":"2026-03-25 12:05:00","signStatus":"1"}
    ]}"#;
    for (first, second, expected) in [
        (login, Some(SCHEDULE), Ok(())),
        (login, Some(r#"{"STATUS":"2"}"#), Ok(())),
        (
            login,
            Some(duplicate),
            Err((Stage::Schedule, Failure::Response(Error::DuplicateId(7)))),
        ),
        (
            login,
            Some(rejected),
            Err((Stage::Schedule, Failure::Response(Error::ServiceStatus))),
        ),
        (
            rejected,
            None,
            Err((Stage::Login, Failure::Response(Error::ServiceStatus))),
        ),
    ] {
        let mut mock = Mock::default();
        mock.replies.push_back(Ok(first));
        if let Some(schedule) = second {
            mock.replies.push_back(Ok(schedule));
        }
        let mut request = [0xaa; 2048];
        let mut response = [0xbb; 2048];
        assert_eq!(
            run(check_schedule(
                &mut mock,
                fake(),
                20_537,
                &mut request,
                &mut response
            )),
            expected
        );
        assert_eq!(mock.requests.len(), if second.is_some() { 2 } else { 1 });
        assert!(mock.requests[0].starts_with("POST /app/user/login.action "));
        if second.is_some() {
            assert!(mock.requests[1].starts_with(
                "GET /app/course/get_stu_course_sched.action?id=12345&dateStr=20260325 "
            ));
            assert!(mock.requests[1].ends_with("sessionId: token.node1\r\n\r\n"));
        }
        assert_eq!(request, [0; 2048]);
        assert_eq!(response, [0; 2048]);
    }
}

#[test]
fn diagnostic_uses_one_exchange_and_clears_both_buffers() {
    for (login, reply, expected) in [
        (false, Ok(STAMP), Ok(())),
        (true, Ok(LOGIN), Ok(())),
        (
            true,
            Ok(r#"{"STATUS":"7","result":{}}"#),
            Err(Failure::Response(Error::ServiceStatus)),
        ),
        (
            true,
            Ok(r#"{"result":"","STATUS":"3"}"#),
            Err(Failure::Response(Error::ServiceStatus)),
        ),
        (
            true,
            Ok(r#"{"STATUS":"0","result":{}}"#),
            Err(Failure::Response(Error::InvalidResponse)),
        ),
        (
            true,
            Ok("<html>error</html>"),
            Err(Failure::Response(Error::InvalidResponse)),
        ),
        (
            true,
            Err(TransportError::HttpStatus(503)),
            Err(Failure::Transport(TransportError::HttpStatus(503))),
        ),
    ] {
        let mut mock = Mock::default();
        mock.replies.push_back(reply);
        let mut request = [0xaa; 2048];
        let mut response = [0xbb; 2048];
        assert_eq!(
            run(check(
                &mut mock,
                login.then(fake),
                &mut request,
                &mut response
            )),
            expected
        );
        assert_eq!(mock.requests.len(), 1);
        let sent = &mock.requests[0];
        if login {
            assert!(sent.starts_with("POST /app/user/login.action "));
        } else {
            assert!(sent.starts_with("POST /app/common/get_timestamp.do?"));
            assert!(sent.ends_with("Content-Length: 0\r\n\r\n"));
            assert!(!sent.contains("sessionId:"));
        }
        assert_eq!(request, [0; 2048]);
        assert_eq!(response, [0; 2048]);
    }
}

#[test]
fn malformed_success_cannot_masquerade_as_a_rejection_or_a_session() {
    for body in [
        r#"{"result":"bad"}"#,
        r#"{"STATUS":"0","result":"missing user"}"#,
        r#"{"STATUS":"0","STATUS":"1","result":{}}"#,
    ] {
        let mut driver = Driver::default();
        assert_eq!(
            driver.step(0, &[Ok(body)]),
            Step::Failed(Stage::Login, Failure::Response(Error::InvalidResponse))
        );
        assert_eq!(driver.step(60, &[]), Step::Wait(840));
    }
}

#[test]
fn authorization_failures_are_throttled_and_network_errors_keep_the_session() {
    let mut driver = Driver::default();
    assert_eq!(
        driver.step(0, &[Ok(r#"{"STATUS":"7"}"#)]),
        Step::Failed(Stage::Login, Failure::Response(Error::ServiceStatus))
    );
    driver.service.disconnect();
    assert_eq!(driver.step(1, &[]), Step::Wait(899));
    assert_eq!(driver.step(900, &[Ok(LOGIN)]), Step::LoggedIn);
    assert_eq!(
        driver.step(900, &[Err(TransportError::Timeout)]),
        Step::Failed(Stage::Schedule, Failure::Transport(TransportError::Timeout))
    );
    assert_eq!(driver.step(900, &[]), Step::Wait(60));
    assert_eq!(
        driver.step(960, &[Err(TransportError::Unauthorized)]),
        Step::Failed(
            Stage::Schedule,
            Failure::Transport(TransportError::Unauthorized)
        )
    );
    assert_eq!(driver.step(960, &[Ok(LOGIN)]), Step::LoggedIn);
    assert_eq!(
        driver.step(1020, &[Ok(SIGNED)]),
        Step::Refreshed {
            total: 1,
            confirmed: 1
        }
    );
    assert_eq!(
        driver
            .mock
            .requests
            .iter()
            .filter(|r| r.starts_with("POST /app/user"))
            .count(),
        3
    );
}

#[test]
fn ambiguous_submission_recovers_by_readback_even_on_direct_cancellation() {
    for interrupted in [false, true] {
        let mut driver = Driver::ready();
        if interrupted {
            let mut request = [0; 2048];
            let mut response = [0; 2048];
            driver.mock.replies.push_back(Ok(STAMP));
            {
                let mut pending = pin!(driver.service.step(
                    &mut driver.mock,
                    fake(),
                    &mut request,
                    &mut response,
                    || Some(at(0))
                ));
                let mut cx = Context::from_waker(Waker::noop());
                assert!(pending.as_mut().poll(&mut cx).is_pending());
                assert!(pending.as_mut().poll(&mut cx).is_pending());
            }
            assert_eq!(request, [0; 2048]);
            assert_eq!(response, [0; 2048]);
        } else {
            assert_eq!(
                driver.step(0, &[Ok(STAMP), Err(TransportError::Network)]),
                Step::Failed(Stage::Submit, Failure::Transport(TransportError::Network))
            );
        }
        assert_eq!(
            driver.step(2, &[Ok(SIGNED)]),
            Step::Refreshed {
                total: 1,
                confirmed: 1
            }
        );
        assert_eq!(driver.step(3, &[]), Step::Wait(3599));
        assert_eq!(driver.mock.requests.len(), 5);
        assert!(driver.mock.requests[4].starts_with("GET /app/course/get_stu_course_sched.action"));
    }
}

#[test]
fn stale_or_bad_clock_never_authorizes_a_write() {
    for (reply, clock, failure) in [
        (STAMP, None, Failure::Clock),
        (
            r#"{"STATUS":"0","timestamp":1774491903000}"#,
            Some(at(0)),
            Failure::Clock,
        ),
        (
            r#"{"STATUS":"0","timestamp":1774405510000}"#,
            Some(at(30)),
            Failure::Window,
        ),
        (
            r#"{"STATUS":"0","timestamp":1774405490000}"#,
            Some(at(0)),
            Failure::Window,
        ),
        (
            r#"{"STATUS":"0","timestamp":123}"#,
            Some(at(0)),
            Failure::Clock,
        ),
    ] {
        let mut driver = Driver::ready();
        driver.mock.replies.push_back(Ok(reply));
        let mut initial = Some(at(0));
        let result = run(driver.service.step(
            &mut driver.mock,
            fake(),
            &mut [0; 2048],
            &mut [0; 2048],
            || initial.take().or(clock),
        ));
        assert_eq!(result, Step::Failed(Stage::Timestamp, failure));
        assert_eq!(driver.mock.requests.len(), 3);
    }
}

#[test]
fn submission_deadline_shrinks_to_the_window_end() {
    let mut driver = Driver::ready();
    let last = r#"{"STATUS":"0","timestamp":1774408202000}"#;
    assert_eq!(
        driver.step(2699, &[Ok(last), Ok(CONFIRMED)]),
        Step::Confirmed
    );
    assert_eq!(driver.mock.deadlines, [1]);
}

#[test]
fn malformed_login_and_undersized_buffers_do_not_leak_or_send_partial_requests() {
    for invalid in [
        r#"{"STATUS":"0","result":{"id":"1&foo=2","sessionId":"0123456789abcdef0123456789abcdef"}}"#,
        r#"{"STATUS":"0","result":{"id":"1","sessionId":"0123456789abcdef0123456789abcde!"}}"#,
        r#"{"STATUS":"0","result":{"id":"1","sessionId":""}}"#,
    ] {
        let mut driver = Driver::default();
        assert_eq!(
            driver.step(0, &[Ok(invalid)]),
            Step::Failed(Stage::Login, Failure::Response(Error::InvalidResponse))
        );
    }
    let mut driver = Driver::default();
    let mut request = [23; 330];
    let mut response = [21; 1024];
    assert_eq!(
        run(driver.service.step(
            &mut driver.mock,
            fake(),
            &mut request,
            &mut response,
            || Some(at(0))
        )),
        Step::Failed(Stage::Login, Failure::Transport(TransportError::Capacity))
    );
    assert!(driver.mock.requests.is_empty());
    assert_eq!(request, [0; 330]);
    assert_eq!(response, [0; 1024]);
}

#[test]
fn server_offset_at_opening_waits_only_until_the_adjusted_window() {
    let mut driver = Driver::ready();
    let start = r#"{"STATUS":"0","timestamp":1774405500000}"#;
    assert_eq!(driver.step(0, &[Ok(start)]), Step::Wait(3));
    assert_eq!(driver.step(1, &[]), Step::Wait(2));
    assert_eq!(driver.step(3, &[Ok(STAMP), Ok(CONFIRMED)]), Step::Confirmed);
}

#[test]
fn error_object_instead_of_schedule_drops_the_expired_session() {
    let mut driver = Driver::ready();
    driver.service.disconnect();
    let expired = r#"{"STATUS":"3","result":{"message":"session expired"}}"#;
    assert_eq!(
        driver.step(100, &[Ok(expired)]),
        Step::Failed(Stage::Schedule, Failure::Response(Error::ServiceStatus))
    );
    assert_eq!(driver.step(100, &[Ok(LOGIN)]), Step::LoggedIn);
    assert_eq!(
        driver.step(160, &[Ok(SIGNED)]),
        Step::Refreshed {
            total: 1,
            confirmed: 1
        }
    );
}

#[test]
fn course_view_tracks_confirmation_and_keeps_last_good_snapshot_across_failures() {
    const NAMED: &str = r#"{"STATUS":"0","result":[
        {"courseName":"物理\u8bfe\uD83D\uDCD6","teacherName":" A\"B\\C\/D\t教授 ",
         "id":"7","classBeginTime":"2026-03-25 10:25:00","classEndTime":"2026-03-25 11:10:00","signStatus":"0"}
    ]}"#;
    let mut driver = Driver::default();
    assert!(driver.service.last_refresh().is_none());
    assert_eq!(driver.step(0, &[Ok(LOGIN)]), Step::LoggedIn);
    assert_eq!(
        driver.step(1, &[Ok(NAMED)]),
        Step::Refreshed {
            total: 1,
            confirmed: 0
        }
    );
    let refreshed = driver.service.last_refresh().unwrap();
    assert_eq!((refreshed.day(), refreshed.second()), (20_537, 37_501));
    let (row, course, teacher, status) = driver.service.courses(at(1)).next().unwrap();
    assert_eq!(row.id, 7);
    assert_eq!(
        (course, teacher, status),
        ("物理课📖", "A\"B\\C/D 教授", Status::Pending)
    );
    assert_eq!(
        driver.service.courses(at(2700)).next().unwrap().3,
        Status::Expired
    );

    driver.service.on_stage(|stage, service| {
        if matches!(stage, Stage::Timestamp | Stage::Submit) {
            assert_eq!(service.courses(at(2)).next().unwrap().3, Status::InFlight);
        }
    });
    assert_eq!(driver.step(2, &[Ok(STAMP), Ok(CONFIRMED)]), Step::Confirmed);
    driver.service.disconnect();
    for (when, response) in [
        (3, Err(TransportError::Dns)),
        (63, Ok(r#"{"STATUS":"0","result":[{"courseName":"bad"}]}"#)),
    ] {
        assert!(matches!(
            driver.step(when, &[response]),
            Step::Failed(Stage::Schedule, _)
        ));
        let (row, course, _, status) = driver.service.courses(at(when)).next().unwrap();
        assert_eq!(row.attendance, Attendance::Confirmed);
        assert_eq!((course, status), ("物理课📖", Status::Confirmed));
        assert_eq!(driver.service.last_refresh().unwrap().second(), 37_501);
    }
    let tomorrow = Time::new(refreshed.day() + 1, 0, 86_400).unwrap();
    assert_eq!(driver.service.courses(tomorrow).count(), 0);

    assert_eq!(
        driver.step(123, &[Ok(r#"{"STATUS":"2"}"#)]),
        Step::Refreshed {
            total: 0,
            confirmed: 0
        }
    );
    assert_eq!(driver.service.last_refresh().unwrap().second(), 37_623);
    assert_eq!(driver.service.courses(at(123)).count(), 0);
}

#[test]
fn optional_metadata_never_invalidates_course_times_or_leaks_between_rows() {
    const ROWS: &str = r#"{"STATUS":"0","result":[
        {"id":"1","classBeginTime":"2026-03-25 10:25:00","classEndTime":"2026-03-25 11:10:00","signStatus":"1",
         "courseName":"第一门","teacherName":{"x":[1,2]}},
        {"id":"2","classBeginTime":"2026-03-25 10:25:00","classEndTime":"2026-03-25 11:10:00","signStatus":"1",
         "courseName":123,"teacherName":"第二位"},
        {"id":"3","classBeginTime":"2026-03-25 10:25:00","classEndTime":"2026-03-25 11:10:00","signStatus":"1",
         "courseName":["abc"],"teacherName":null},
        {"id":"4","classBeginTime":"2026-03-25 10:25:00","classEndTime":"2026-03-25 11:10:00","signStatus":"1"}
    ]}"#;
    let mut driver = Driver::default();
    assert_eq!(driver.step(0, &[Ok(LOGIN)]), Step::LoggedIn);
    assert_eq!(
        driver.step(1, &[Ok(ROWS)]),
        Step::Refreshed {
            total: 4,
            confirmed: 4
        }
    );
    let rows = driver
        .service
        .courses(at(1))
        .map(|(course, name, teacher, _)| (course.id, name, teacher))
        .collect::<Vec<_>>();
    assert_eq!(
        rows,
        [
            (1, "第一门", ""),
            (2, "", "第二位"),
            (3, "", ""),
            (4, "", "")
        ]
    );
    driver.service.disconnect();
    assert!(matches!(
        driver.step(2, &[Ok(SIGNED)]),
        Step::Refreshed { total: 1, .. }
    ));
    let (row, name, teacher, _) = driver.service.courses(at(2)).next().unwrap();
    assert_eq!((row.id, name, teacher), (7, "", ""));
}

#[test]
fn labels_bound_decoded_bytes_and_discard_invalid_escapes() {
    let mut labels = [display::Labels::new()];
    let long = std::format!(
        r#"{{"result":[{{"courseName":"{}甲","teacherName":"{}\uD83D\uDCD6"}}]}}"#,
        "A".repeat(95),
        "乙".repeat(15)
    );
    display::replace(&mut labels, long.as_bytes());
    assert_eq!(labels[0].course.as_str(), "A".repeat(95));
    assert_eq!(labels[0].teacher.as_str(), "乙".repeat(15));
    for invalid in [r"\uDE00", r"\uD83D", r"\uD83D\u0000", r"\u00xz", r"\z"] {
        let body =
            std::format!(r#"{{"result":[{{"courseName":"x{invalid}","teacherName":"\u7532"}}]}}"#,);
        display::replace(&mut labels, body.as_bytes());
        assert!(labels[0].course.is_empty());
        assert_eq!(labels[0].teacher.as_str(), "甲");
    }
}
