//! The futures behind the API's promises: polled as they're made, then each time the runtime
//! polls (once an engine cycle), with it entered, so they may call JS between their awaits.

use std::{
    cell::RefCell,
    future::Future,
    pin::Pin,
    task::{Context, Poll, Waker},
};

use mozjs::{jsapi, jsval::ObjectValue, rooted};

use crate::{
    context,
    error::{self, Error, Result},
    runtime::State,
    Value,
};

type Task = (Pin<Box<dyn Future<Output = Result<Value<'static>>>>>, Value<'static>);

/// A runtime's futures still to settle.
#[derive(Default)]
pub(crate) struct Pending(RefCell<Vec<Task>>);

/// A promise settling with `future`'s result. The future is polled once now (so its body starts
/// in the cycle it was called), then on each [`poll`].
pub fn spawn<F: Future<Output = Result<Value<'static>>> + 'static>(future: F) -> Result<Value<'static>> {
    let mut future: Pin<Box<dyn Future<Output = Result<Value<'static>>>>> = Box::pin(future);
    let first = crate::side::rust(|| future.as_mut().poll(&mut Context::from_waker(Waker::noop())));
    let cx = context::cx();
    // SAFETY: rooted at once.
    let promise = unsafe {
        rooted!(in(cx) let executor = std::ptr::null_mut::<jsapi::JSObject>());
        jsapi::JS::NewPromiseObject(cx, executor.handle().into())
    };
    if promise.is_null() {
        return Err(error::take_pending(cx));
    }
    let promise = Value::from_raw(ObjectValue(promise));
    match first {
        Poll::Ready(result) => settle(&promise, result),
        Poll::Pending => {
            let state = context::current().ok_or_else(|| Error::Message("no runtime is entered".to_owned()))?;
            state.pending.0.borrow_mut().push((future, promise.clone()));
        }
    }
    Ok(promise)
}

fn settle(promise: &Value<'static>, result: Result<Value<'static>>) {
    let cx = context::cx();
    let value = match &result {
        Ok(value) => value.clone(),
        Err(error) => error::to_value(error),
    };
    // SAFETY: the promise and the value are rooted.
    unsafe {
        rooted!(in(cx) let object = promise.raw().to_object());
        let settled = match result {
            Ok(_) => jsapi::JS::ResolvePromise(cx, object.handle().into(), value.handle().into()),
            Err(_) => jsapi::JS::RejectPromise(cx, object.handle().into(), value.handle().into()),
        };
        if !settled {
            let _ = error::take_pending(cx);
        }
    }
}

/// Polls every future waiting in `state`'s runtime once, settling those done. Whether any still
/// wait.
pub(crate) fn poll(state: &State) -> bool {
    let tasks = std::mem::take(&mut *state.pending.0.borrow_mut());
    let mut waiting = Vec::with_capacity(tasks.len());
    for (mut future, promise) in tasks {
        if context::terminating() {
            waiting.push((future, promise));
            continue;
        }
        match crate::side::rust(|| future.as_mut().poll(&mut Context::from_waker(Waker::noop()))) {
            Poll::Pending => waiting.push((future, promise)),
            Poll::Ready(result) => settle(&promise, result),
        }
    }
    // Futures made while these were polled went in behind them.
    let mut list = state.pending.0.borrow_mut();
    let made = std::mem::take(&mut *list);
    *list = waiting;
    list.extend(made);
    !list.is_empty()
}

/// Drops every future waiting in `state`'s runtime, before it goes.
pub(crate) fn clear(state: &State) {
    let tasks = std::mem::take(&mut *state.pending.0.borrow_mut());
    drop(tasks);
}
