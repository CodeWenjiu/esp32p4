//! Decode a complete response body, borrowing only the relevant fields.
//! Never interpret a missing result or an HTTP error page as an empty day.
use crate::{Action, Course, Error, Request, Response, Scheduler, Time};
use heapless::Vec;
use serde::Deserialize;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Row<'a> {
    id: &'a str,
    class_begin_time: &'a str,
    class_end_time: &'a str,
    sign_status: &'a str,
}

#[derive(Deserialize)]
struct Schedule<'a, const N: usize> {
    #[serde(rename = "STATUS")]
    status: &'a str,
    #[serde(borrow)]
    result: Option<Vec<Row<'a>, N>>,
}

#[derive(Deserialize)]
pub(super) struct Envelope<'a> {
    #[serde(rename = "STATUS")]
    pub(super) status: &'a str,
}

#[derive(Deserialize)]
struct Receipt<'a> {
    #[serde(rename = "STATUS")]
    status: &'a str,
    #[serde(borrow)]
    result: Option<Confirmation<'a>>,
}

#[derive(Deserialize)]
struct Confirmation<'a> {
    #[serde(rename = "stuSignStatus")]
    signed: &'a str,
}

// serde-json-core recursively skips unknown arrays and objects. Bound that
// recursion before calling it, even for irrelevant fields in an error body.
pub(super) fn decode<'a, T: Deserialize<'a>>(body: &'a [u8]) -> Result<T, Error> {
    let mut depth = 0u8;
    let mut quoted = false;
    let mut escape = false;
    for &b in body {
        match b {
            _ if escape => escape = false,
            b'\\' if quoted => escape = true,
            b'"' => quoted = !quoted,
            _ if quoted => (),
            b'{' | b'[' if depth < 6 => depth += 1,
            b'}' | b']' if depth > 0 => depth -= 1,
            b'{' | b'[' | b'}' | b']' => return Err(Error::InvalidResponse),
            _ => (),
        }
    }
    if quoted || depth != 0 {
        return Err(Error::InvalidResponse);
    }
    serde_json_core::from_slice(body)
        .map(|(response, _)| response)
        .map_err(|_| Error::InvalidResponse)
}

pub(super) fn schedule<const N: usize>(body: &[u8], day: u32) -> Result<Vec<Course, N>, Error> {
    let response: Schedule<'_, N> = match decode(body) {
        Ok(response) => response,
        // A session error can carry an object or string in place of the
        // normal array. Do not retry that rejected session indefinitely.
        Err(error) => {
            return match decode::<Envelope<'_>>(body) {
                Ok(reply) if !matches!(reply.status, "0" | "2") => Err(Error::ServiceStatus),
                _ => Err(error),
            };
        }
    };
    let mut courses = Vec::new();
    match response.status {
        "2" if response.result.as_ref().is_none_or(Vec::is_empty) => return Ok(courses),
        "0" => (),
        _ => return Err(Error::ServiceStatus),
    }
    for row in response.result.ok_or(Error::InvalidResponse)? {
        let course = Course::from_fields(
            day,
            row.id,
            row.class_begin_time,
            row.class_end_time,
            row.sign_status,
        )?;
        courses.push(course).map_err(|_| Error::Capacity)?;
    }
    Ok(courses)
}

impl<const N: usize> Scheduler<N> {
    /// Complete an action from a successful HTTP response with the original
    /// service's JSON schema. Uses the reported class interval as the window.
    /// Decode and service errors also complete the request. A failed read is
    /// retried, while an ambiguous submission requires readback.
    pub fn finish_json(&mut self, now: Time, request: Request, body: &[u8]) -> Result<(), Error> {
        let error = match request.action {
            Action::Refresh => match schedule::<N>(body, request.day) {
                Ok(rows) => return self.finish(now, request, Response::Schedule(&rows)),
                Err(e) => e,
            },
            Action::Submit(_) => match decode::<Receipt<'_>>(body) {
                Ok(Receipt {
                    status: "0",
                    result: Some(Confirmation { signed: "1" }),
                }) => return self.finish(now, request, Response::Confirmed),
                Ok(_) => Error::ServiceStatus,
                Err(e) => e,
            },
        };
        self.finish(now, request, Response::Unknown)?;
        Err(error)
    }
}
