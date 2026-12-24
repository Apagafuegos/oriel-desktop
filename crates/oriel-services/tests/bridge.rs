//! The bridge, with a service that only waits.

#![allow(clippy::unwrap_used)]

use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::Duration;

use oriel_services::ServiceError;
use oriel_services::bridge::{Events, Latest, Request, ServiceRuntime};

struct Mock {
    finished: AtomicU32,
    events: Events<u32>,
}

/// Answers with its number after a while.
struct Wait(u32, Duration);

impl Request<Mock> for Wait {
    type Reply = u32;

    async fn run(self, service: Arc<Mock>) -> Result<u32, ServiceError> {
        tokio::time::sleep(self.1).await;
        service.finished.fetch_add(1, Ordering::SeqCst);
        service.events.emit(self.0);
        Ok(self.0)
    }
}

fn start() -> (ServiceRuntime<Mock, u32>, tokio::runtime::Runtime) {
    let services = ServiceRuntime::start(|events| {
        Ok(Mock {
            finished: AtomicU32::new(0),
            events,
        })
    })
    .unwrap();
    // Stands for the executor of the interface, which knows nothing about the services.
    let interface = tokio::runtime::Builder::new_current_thread()
        .enable_time()
        .build()
        .unwrap();
    (services, interface)
}

const fn ms(count: u64) -> Duration {
    Duration::from_millis(count)
}

#[test]
fn bridge_answers_on_another_executor() {
    let (services, interface) = start();
    let answer = services.handle().call(Wait(7, ms(1)));
    assert_eq!(interface.block_on(answer), Ok(7));
}

#[test]
fn bridge_drops_stale_answers() {
    let (services, interface) = start();
    let (handle, latest) = (services.handle(), Latest::default());
    let slow = handle.call_latest(&latest, Wait(1, ms(60)));
    let fast = handle.call_latest(&latest, Wait(2, ms(1)));
    assert_eq!(interface.block_on(fast), Some(Ok(2)));
    assert_eq!(interface.block_on(slow), None);
}

#[test]
fn bridge_finishes_work_whose_answer_nobody_wants() {
    let (services, interface) = start();
    let handle = services.handle();
    let mut events = handle.events();
    drop(handle.call(Wait(3, ms(10))));
    assert_eq!(interface.block_on(events.next()), Some(3));
}

#[test]
fn bridge_tells_that_the_application_is_closing() {
    let (services, interface) = start();
    let answer = services.handle().call(Wait(4, Duration::from_secs(60)));
    drop(services);
    assert_eq!(interface.block_on(answer), Err(ServiceError::Stopped));
}
