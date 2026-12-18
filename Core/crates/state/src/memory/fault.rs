use std::cell::RefCell;
use std::io;
use std::path::Path;

type Hook = Box<dyn Fn(&str, &Path) -> Option<io::Error>>;

thread_local! {
    static HOOK: RefCell<Option<Hook>> = const { RefCell::new(None) };
}

pub(crate) fn fault(op: &str, path: &Path) -> io::Result<()> {
    HOOK.with(|hook| match hook.borrow().as_ref() {
        Some(hook) => match hook(op, path) {
            Some(error) => Err(error),
            None => Ok(()),
        },
        None => Ok(()),
    })
}

#[cfg(test)]
pub(crate) struct FaultGuard;

#[cfg(test)]
pub(crate) fn with_fault(hook: Hook) -> FaultGuard {
    HOOK.with(|current| {
        let previous = current.borrow_mut().replace(hook);
        assert!(previous.is_none(), "memory fault hooks cannot nest");
    });
    FaultGuard
}

#[cfg(test)]
impl Drop for FaultGuard {
    fn drop(&mut self) {
        HOOK.with(|current| {
            current.borrow_mut().take();
        });
    }
}
