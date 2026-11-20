// SPDX-License-Identifier: GPL-3.0-or-later

//! The sleep timer's fade: the volume lowered to silence over a few
//! seconds, then whatever ends it (a pause). Choosing another timer, or
//! none, cancels it.

use std::cell::Cell;
use std::rc::Rc;
use std::time::{Duration, Instant};

use beacon_core::playback;
use gtk::glib;

/// Starts fades, and cancels the one running. Clones share it.
#[derive(Debug, Default, Clone)]
pub struct Fades {
    /// The fade that may run: any other has been cancelled.
    current: Rc<Cell<u64>>,
}

impl Fades {
    /// Stop the fade running, if any, where it is.
    pub fn cancel(&self) {
        self.current.set(self.current.get() + 1);
    }

    /// Fade out over `length`, a step each `step`: each step sets the
    /// volume (`set_volume`) to a share of the one chosen (`volume`, read
    /// each step, so a change made during the fade counts), then `done`
    /// runs once it is silent. A fade cancelled runs neither again.
    pub fn start(
        &self,
        length: Duration,
        step: Duration,
        volume: impl Fn() -> f64 + 'static,
        set_volume: impl Fn(f64) + 'static,
        done: impl FnOnce() + 'static,
    ) {
        self.cancel();
        let current = self.current.clone();
        let this = current.get();
        let started = Instant::now();
        // On the thread's own main loop (the window's, or a test's).
        glib::MainContext::ref_thread_default().spawn_local(async move {
            loop {
                glib::timeout_future(step).await;
                if current.get() != this {
                    return;
                }
                let elapsed = started.elapsed();
                if elapsed >= length {
                    done();
                    return;
                }
                // `fade_volume` fades over `FADE`; this fade's length
                // scales it.
                let along = elapsed.mul_f64(playback::FADE.as_secs_f64() / length.as_secs_f64());
                set_volume(playback::fade_volume(volume(), along));
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;

    use super::*;

    const LENGTH: Duration = Duration::from_millis(200);
    const STEP: Duration = Duration::from_millis(10);

    /// Run `context` for `ms` milliseconds.
    fn run(context: &glib::MainContext, ms: u64) {
        let until = Instant::now() + Duration::from_millis(ms);
        while Instant::now() < until {
            while context.iteration(false) {}
            std::thread::sleep(Duration::from_millis(2));
        }
    }

    /// A fade, the volumes it set and whether it ended.
    fn fade(fades: &Fades, chosen: &Rc<Cell<f64>>) -> (Rc<RefCell<Vec<f64>>>, Rc<Cell<bool>>) {
        let (set, ended) = (Rc::new(RefCell::new(Vec::new())), Rc::new(Cell::new(false)));
        let (s, e, c) = (set.clone(), ended.clone(), chosen.clone());
        fades.start(
            LENGTH,
            STEP,
            move || c.get(),
            move |volume| s.borrow_mut().push(volume),
            move || e.set(true),
        );
        (set, ended)
    }

    #[test]
    fn a_fade_lowers_the_volume_then_ends() {
        let context = glib::MainContext::new();
        context
            .with_thread_default(|| {
                let fades = Fades::default();
                let chosen = Rc::new(Cell::new(0.8));
                let (set, ended) = fade(&fades, &chosen);
                run(&context, 400);
                assert!(ended.get());
                let set = set.borrow();
                assert!(set.len() > 3);
                assert!(set.windows(2).all(|w| w[1] <= w[0]), "{set:?}");
                assert!(set[0] <= 0.8);
            })
            .unwrap();
    }

    /// Another timer chosen during the fade: it neither pauses nor touches
    /// the volume again.
    #[test]
    fn a_cancelled_fade_stops_where_it_is() {
        let context = glib::MainContext::new();
        context
            .with_thread_default(|| {
                let fades = Fades::default();
                let chosen = Rc::new(Cell::new(0.8));
                let (set, ended) = fade(&fades, &chosen);
                run(&context, 60);
                fades.cancel();
                let steps = set.borrow().len();
                run(&context, 300);
                assert!(!ended.get(), "a cancelled fade does not pause");
                assert_eq!(set.borrow().len(), steps, "nor sets the volume");
            })
            .unwrap();
    }

    /// The volume chosen during a fade is the one it fades from.
    #[test]
    fn a_fade_follows_the_volume_chosen() {
        let context = glib::MainContext::new();
        context
            .with_thread_default(|| {
                let fades = Fades::default();
                let chosen = Rc::new(Cell::new(1.0));
                let (set, _) = fade(&fades, &chosen);
                run(&context, 20);
                chosen.set(0.1);
                run(&context, 40);
                let last = *set.borrow().last().unwrap();
                assert!(last <= 0.1, "{last}");
                fades.cancel();
            })
            .unwrap();
    }
}
