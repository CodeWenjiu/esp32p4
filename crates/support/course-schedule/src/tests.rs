use super::*;

fn at(second: u32) -> Time {
    Time::new(20_537, second, second.into()).unwrap()
}

fn course(id: u32) -> Course {
    Course {
        id,
        opens_at: 100,
        closes_at: 300,
        attendance: Attendance::Unsigned,
    }
}

fn start<const N: usize>(s: &mut Scheduler<N>, now: Time, action: Action) -> Request {
    let Poll::Start(request) = s.poll(now) else {
        panic!("expected {action:?}");
    };
    assert_eq!(request.day, now.day);
    assert_eq!(request.action, action);
    request
}

fn refresh<const N: usize>(s: &mut Scheduler<N>, now: Time, courses: &[Course]) {
    let request = start(s, now, Action::Refresh);
    s.finish(now, request, Response::Schedule(courses)).unwrap();
}

#[test]
fn boot_and_reboot_read_server_state_first() {
    let mut s = Scheduler::<1>::new();
    let signed = Course {
        attendance: Attendance::Confirmed,
        ..course(1)
    };
    let now = at(123);
    refresh(&mut s, now, &[signed]);
    assert_eq!(s.status(now, 1), Some(Status::Confirmed));
    assert_eq!(s.poll(now), Poll::WaitSeconds(3600));

    let mut rebooted = Scheduler::<1>::new();
    let boot = Time::new(now.day, now.second, 0).unwrap();
    let request = start(&mut rebooted, boot, Action::Refresh);
    rebooted.finish(boot, request, Response::Retry).unwrap();
    assert_eq!(rebooted.poll(boot), Poll::WaitSeconds(60));
    refresh(
        &mut rebooted,
        Time::new(now.day, 183, 60).unwrap(),
        &[signed],
    );
    assert_eq!(rebooted.status(now, 1), Some(Status::Confirmed));
}

#[test]
fn only_submit_in_window_and_prioritize_earliest_close() {
    let mut s = Scheduler::<2>::new();
    let short = Course {
        closes_at: 102,
        ..course(2)
    };
    refresh(&mut s, at(80), &[course(1), short]);
    assert_eq!(s.poll(at(99)), Poll::WaitSeconds(1));
    let request = start(&mut s, at(100), Action::Submit(2));
    assert_eq!(s.poll(at(101)), Poll::WaitSeconds(29));
    assert_eq!(s.status(at(101), 2), Some(Status::InFlight));
    s.finish(at(101), request, Response::Retry).unwrap();
    assert_eq!(s.status(at(102), 2), Some(Status::Expired));
    let next = start(&mut s, at(102), Action::Submit(1));
    s.finish(at(102), next, Response::Confirmed).unwrap();
    assert_eq!(s.poll(at(161)), Poll::WaitSeconds(3519));
}

#[test]
fn retry_interval_uses_monotonic_time_even_if_the_clock_jumps() {
    let mut s = Scheduler::<1>::new();
    refresh(&mut s, at(100), &[course(7)]);
    let request = start(&mut s, at(100), Action::Submit(7));
    s.finish(at(101), request, Response::Retry).unwrap();
    let later = Time::new(20_537, 210, 110).unwrap();
    assert_eq!(s.poll(later), Poll::WaitSeconds(51));
    assert_eq!(s.status(later, 7), Some(Status::RetryScheduled));
    start(
        &mut s,
        Time::new(later.day, 261, 161).unwrap(),
        Action::Submit(7),
    );
}

#[test]
fn lost_response_requires_readback_and_preserves_cooldown() {
    let mut s = Scheduler::<1>::new();
    refresh(&mut s, at(100), &[course(7)]);
    let request = start(&mut s, at(100), Action::Submit(7));
    s.finish(at(101), request, Response::Unknown).unwrap();
    assert_eq!(s.status(at(101), 7), Some(Status::AwaitingConfirmation));
    let check = start(&mut s, at(101), Action::Refresh);
    assert_eq!(
        s.finish(at(102), request, Response::Confirmed),
        Err(Error::StaleRequest)
    );
    s.finish(at(102), check, Response::Schedule(&[course(7)]))
        .unwrap();
    assert_eq!(s.poll(at(103)), Poll::WaitSeconds(58));
    let retry = start(&mut s, at(161), Action::Submit(7));
    assert_eq!(
        s.finish(at(162), request, Response::Retry),
        Err(Error::StaleRequest)
    );
    s.finish(at(162), retry, Response::Confirmed).unwrap();
    assert_eq!(s.status(at(162), 7), Some(Status::Confirmed));
}

#[test]
fn deadline_invalidates_a_hung_request_and_unknown_status_prevents_replay() {
    let mut s = Scheduler::<1>::new();
    refresh(&mut s, at(100), &[course(7)]);
    let request = start(&mut s, at(100), Action::Submit(7));
    assert_eq!(
        s.finish(at(130), request, Response::Confirmed),
        Err(Error::StaleRequest)
    );
    let uncertain = Course {
        attendance: Attendance::Unknown,
        ..course(7)
    };
    refresh(&mut s, at(130), &[uncertain]);
    assert_eq!(s.poll(at(189)), Poll::WaitSeconds(1));
    refresh(&mut s, at(190), &[uncertain]);
    assert_eq!(s.status(at(190), 7), Some(Status::AwaitingConfirmation));
    assert_eq!(s.poll(at(190)), Poll::WaitSeconds(60));
}

#[test]
fn disconnect_cancels_request_and_merges_reordered_rows_by_id() {
    let mut s = Scheduler::<2>::new();
    refresh(&mut s, at(100), &[course(1), course(2)]);
    let first = start(&mut s, at(100), Action::Submit(1));
    s.finish(at(101), first, Response::Confirmed).unwrap();
    let second = start(&mut s, at(101), Action::Submit(2));
    s.disconnect(at(102));
    assert_eq!(
        s.finish(at(103), second, Response::Retry),
        Err(Error::StaleRequest)
    );
    refresh(&mut s, at(104), &[course(2), course(1)]);
    assert_eq!(s.status(at(104), 1), Some(Status::Confirmed));
    assert_eq!(s.poll(at(104)), Poll::WaitSeconds(58));
    start(&mut s, at(162), Action::Submit(2));
}

#[test]
fn midnight_replaces_the_day_even_if_an_old_request_completes_late() {
    let mut s = Scheduler::<1>::new();
    let last = at(DAY - 1);
    let request = start(&mut s, last, Action::Refresh);
    assert_eq!(s.poll(last), Poll::WaitSeconds(1));
    let today = Time::new(20_538, 0, DAY.into()).unwrap();
    assert_eq!(
        s.finish(today, request, Response::Schedule(&[course(1)])),
        Err(Error::StaleRequest)
    );
    refresh(&mut s, today, &[]);
    assert_eq!(s.status(today, 1), None);
}

#[test]
fn malformed_snapshots_are_rejected_atomically_and_throttled() {
    assert!(matches!(Time::new(20_537, DAY, 0), Err(Error::InvalidTime)));
    let mut s = Scheduler::<2>::new();
    refresh(&mut s, at(0), &[course(1)]);
    s.disconnect(at(1));
    let invalid = Course {
        closes_at: 100,
        ..course(2)
    };
    let outside = Course {
        closes_at: DAY + 1,
        ..course(2)
    };
    for (i, (rows, error)) in [
        (&[course(2), course(3), course(4)][..], Error::Capacity),
        (&[course(2), course(2)], Error::DuplicateId(2)),
        (&[course(3), invalid], Error::InvalidWindow(2)),
        (&[outside], Error::InvalidWindow(2)),
    ]
    .into_iter()
    .enumerate()
    {
        let now = at(1 + i as u32 * 60);
        let request = start(&mut s, now, Action::Refresh);
        assert_eq!(
            s.finish(now, request, Response::Confirmed),
            Err(Error::WrongResponse)
        );
        assert_eq!(s.finish(now, request, Response::Schedule(rows)), Err(error));
        assert_eq!(s.status(now, 1), Some(Status::AwaitingConfirmation));
        assert_eq!(s.status(now, 3), None);
        assert_eq!(s.poll(now), Poll::WaitSeconds(60));
    }
}

#[test]
fn interrupted_refresh_blocks_queued_submissions_until_a_successful_read() {
    let mut s = Scheduler::<1>::new();
    refresh(&mut s, at(90), &[course(5)]);
    s.disconnect(at(99));
    let lost_read = start(&mut s, at(100), Action::Refresh);
    s.disconnect(at(101));
    assert_eq!(
        s.finish(at(102), lost_read, Response::Schedule(&[course(5)])),
        Err(Error::StaleRequest)
    );
    assert_eq!(s.poll(at(103)), Poll::WaitSeconds(58));
    assert_eq!(s.status(at(103), 5), Some(Status::AwaitingConfirmation));
    refresh(&mut s, at(161), &[course(5)]);
    start(&mut s, at(161), Action::Submit(5));
}

#[test]
fn lost_submission_acknowledged_by_the_server_is_never_replayed() {
    let mut s = Scheduler::<1>::new();
    refresh(&mut s, at(100), &[course(7)]);
    let lost = start(&mut s, at(100), Action::Submit(7));
    s.disconnect(at(101));
    let confirmed = Course {
        attendance: Attendance::Confirmed,
        ..course(7)
    };
    refresh(&mut s, at(103), &[confirmed]);
    assert_eq!(
        s.finish(at(104), lost, Response::Retry),
        Err(Error::StaleRequest)
    );
    assert_eq!(s.status(at(163), 7), Some(Status::Confirmed));
    assert_eq!(s.poll(at(163)), Poll::WaitSeconds(3540));
}

#[test]
fn late_submit_cannot_replace_todays_refresh_or_mark_a_reused_id_signed() {
    let mut s = Scheduler::<1>::new();
    let late = at(DAY - 2);
    refresh(
        &mut s,
        late,
        &[Course {
            closes_at: DAY,
            ..course(1)
        }],
    );
    let old = start(&mut s, late, Action::Submit(1));

    let today = Time::new(20_538, 0, DAY.into()).unwrap();
    let fresh = start(&mut s, today, Action::Refresh);
    assert_eq!(
        s.finish(late, old, Response::Confirmed),
        Err(Error::StaleRequest)
    );
    s.finish(today, fresh, Response::Schedule(&[course(1)]))
        .unwrap();
    assert_eq!(s.status(today, 1), Some(Status::Pending));
    assert_eq!(s.poll(today), Poll::WaitSeconds(100));
}

#[test]
fn query_date_round_trips_across_leap_days_and_centuries() {
    for (text, day) in [
        ("19700101", 0),
        ("20000229", 11_016),
        ("20240229", 19_782),
        ("20260325", 20_537),
        ("99991231", 2_932_896),
    ] {
        assert_eq!(parse_day(text), Ok(day));
        assert_eq!(format_day(day).unwrap(), text.as_bytes());
    }
    for input in [
        "19691231", "20230229", "21000229", "20260100", "20260431", "20261301", "2026011",
        "+0260125", "2年0125",
    ] {
        assert_eq!(parse_day(input), Err(Error::InvalidDate));
    }
    assert_eq!(format_day(2_932_897), Err(Error::InvalidDate));
    assert_eq!(format_day(u32::MAX), Err(Error::InvalidDate));
}

#[test]
fn borrowed_fields_preserve_windows_and_require_explicit_attendance() {
    let day = parse_day("20260325").unwrap();
    let decode = |id, status| {
        Course::from_fields(
            day,
            id,
            "2026-03-25 10:25:01",
            "2026-03-25 12:00:00",
            status,
        )
    };
    let row = decode("1234567", "0").unwrap();
    assert_eq!(
        row,
        Course {
            id: 1_234_567,
            opens_at: 37_501,
            closes_at: 43_200,
            attendance: Attendance::Unsigned
        }
    );
    assert_eq!(
        decode("1234567", "1").unwrap().attendance,
        Attendance::Confirmed
    );
    for id in ["", "+1", " 1", "-1", "01", "1a", "4294967296"] {
        assert_eq!(decode(id, "0"), Err(Error::InvalidId));
    }
    let now = at(row.opens_at);
    let mut scheduler = Scheduler::<1>::new();
    refresh(&mut scheduler, now, &[decode("1234567", "2").unwrap()]);
    assert_eq!(
        scheduler.status(now, row.id),
        Some(Status::AwaitingConfirmation)
    );
    assert_eq!(scheduler.poll(now), Poll::WaitSeconds(60));
    start(&mut scheduler, at(row.opens_at + 60), Action::Refresh);
}

#[test]
fn malformed_or_cross_day_timestamps_are_rejected() {
    let row = |end| Course::from_fields(20_537, "7", "2026-03-25 09:00:00", end, "0");
    for text in [
        "2026-03-25 24:00:00",
        "2026-03-25 10:60:00",
        "2026-03-25 10:42:60",
        "2026-03-25T10:42:00",
        "2026-03-25 10:42:00Z",
        "2026-03-25 10:42:+0",
        "2026-03-25 10:42:é",
    ] {
        assert_eq!(row(text), Err(Error::InvalidTime));
    }
    assert_eq!(row("2026-02-29 12:00:00"), Err(Error::InvalidDate));
    assert_eq!(row("2026-03-26 00:00:00"), Err(Error::WrongDay));
    assert_eq!(row("2026-03-25 09:00:00"), Err(Error::InvalidWindow(7)));
}

#[test]
fn service_json_handles_empty_days_and_rejects_incomplete_or_deep_replies() {
    let now = at(100);
    for body in [
        r#"{"STATUS":"2"}"#,
        r#"{"STATUS":"2","result":null}"#,
        r#"{"STATUS":"0","result":[]}"#,
    ] {
        let mut s = Scheduler::<1>::new();
        let request = start(&mut s, now, Action::Refresh);
        s.finish_json(now, request, body.as_bytes()).unwrap();
        assert_eq!(s.poll(now), Poll::WaitSeconds(3600));
    }
    for body in [
        r#"{"STATUS":"0"}"#,
        r#"{"STATUS":"0","result":[{}]}"#,
        r#"{"STATUS":"0","result":null}"#,
        r#"{"STATUS":"9","result":[]}"#,
        r#"{"STATUS":"2","foo":[[[[[[]]]]]]}"#,
        r#"{"STATUS":"2"} extra"#,
        r#"<html>Expired</html>"#,
    ] {
        let mut s = Scheduler::<1>::new();
        let request = start(&mut s, now, Action::Refresh);
        assert!(s.finish_json(now, request, body.as_bytes()).is_err());
        assert_eq!(s.poll(now), Poll::WaitSeconds(60));
    }
}

#[test]
fn service_json_borrows_rows_and_requires_both_success_indicators() {
    let body = r#"{"STATUS":"0","result":[{"courseName":"电路 [\\] \"实验\"","id":"1234567","classBeginTime":"2026-03-25 00:01:40","classEndTime":"2026-03-25 01:30:00","signStatus":"0"}]}"#;
    let now = at(100);
    let mut full = Scheduler::<0>::new();
    let request = start(&mut full, now, Action::Refresh);
    assert!(full.finish_json(now, request, body.as_bytes()).is_err());
    for (receipt, ok) in [
        (r#"{"STATUS":"0","result":{"stuSignStatus":"1"}}"#, true),
        (r#"{"STATUS":"2","result":{"stuSignStatus":"1"}}"#, false),
        (r#"{"STATUS":"0","result":{"stuSignStatus":"0"}}"#, false),
        (r#"{"STATUS":"0","result":null}"#, false),
        ("", false),
    ] {
        let mut s = Scheduler::<1>::new();
        let request = start(&mut s, now, Action::Refresh);
        s.finish_json(now, request, body.as_bytes()).unwrap();
        let submit = start(&mut s, now, Action::Submit(1_234_567));
        assert_eq!(s.finish_json(now, submit, receipt.as_bytes()).is_ok(), ok);
        if ok {
            assert_eq!(s.status(now, 1_234_567), Some(Status::Confirmed));
        } else {
            start(&mut s, now, Action::Refresh);
        }
    }
}
