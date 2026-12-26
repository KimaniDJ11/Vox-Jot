//! IO/control jobs run on reused standard blocking workers. Factories construct
//! their futures on that worker; model inference keeps its own resource owner.
use std::future::Future;

pub(crate) async fn run_background<T, F, Fut>(operation: &'static str, task: F) -> Result<T, String>
where
    T: Send + 'static,
    F: FnOnce() -> Fut + Send + 'static,
    Fut: Future<Output = Result<T, String>> + 'static,
{
    let handle = tokio::runtime::Handle::current();
    tokio::task::spawn_blocking(move || handle.block_on(task()))
        .await
        .map_err(|error| format!("Background operation {operation} failed: {error}"))?
}

#[cfg(test)]
mod tests;
