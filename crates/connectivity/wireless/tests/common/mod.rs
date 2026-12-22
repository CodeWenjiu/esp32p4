use core::{
    future::Future,
    pin::pin,
    task::{Context, Poll, Waker},
};

#[track_caller]
pub fn ready<T>(future: impl Future<Output = T>) -> T {
    let mut future = pin!(future);
    let mut cx = Context::from_waker(Waker::noop());
    match future.as_mut().poll(&mut cx) {
        Poll::Ready(value) => value,
        Poll::Pending => panic!("future suspended"),
    }
}
