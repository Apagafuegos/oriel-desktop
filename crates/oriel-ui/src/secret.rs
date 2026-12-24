use std::time::Duration;

use gpui::{Context, Task};

/// How long a secret stays visible.
const VISIBLE_FOR: Duration = Duration::from_secs(30);

/// Always the same number of dots, because the length of a password is a secret too.
#[must_use]
pub const fn concealed() -> &'static str {
    "••••••••••"
}

/// Runs `conceal` once the secret has been visible for long enough. Drop the task to stop that.
pub fn conceal_later<V: 'static>(
    cx: &mut Context<V>,
    conceal: impl FnOnce(&mut V, &mut Context<V>) + 'static,
) -> Task<()> {
    cx.spawn(async move |this, cx| {
        cx.background_executor().timer(VISIBLE_FOR).await;
        let _ = this.update(cx, conceal);
    })
}
