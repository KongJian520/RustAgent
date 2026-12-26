//! Object-safe boxed future alias used across plugin and interceptor traits.

use std::future::Future;
use std::pin::Pin;

/// A heap-allocated, `Send` future for object-safe async trait methods.
pub type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;
