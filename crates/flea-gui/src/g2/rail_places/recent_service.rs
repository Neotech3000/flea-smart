//! The Recent place's async history and Home walk, joined without blocking GPUI.
use super::Places;
use flea::ui_logic_rail_places::recent::Visit;
use gpui::Context;
use std::{
    path::PathBuf,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
};

/// Reads opened-file history and adds the newest modified files from Home.
pub fn read_recent(path: &str, home: &str, cancelled: &AtomicBool) -> Vec<Visit> {
    let history = super::read_history(path);
    let stamps: std::collections::HashMap<&str, &str> = history
        .iter()
        .map(|visit| (visit.path.as_str(), visit.stamp.as_str()))
        .collect();
    let mut seen = std::collections::HashSet::new();
    let mut visits = Vec::new();
    for path in super::super::recent_scan::scan(&PathBuf::from(home), cancelled) {
        let stamp = stamps.get(path.as_str()).copied().unwrap_or_default();
        seen.insert(path.clone());
        visits.push(Visit {
            path,
            stamp: stamp.to_owned(),
        });
    }
    visits.extend(
        history
            .into_iter()
            .filter(|visit| seen.insert(visit.path.clone())),
    );
    visits
}

impl Places {
    /// Rebuilds main Recent; a superseded Home walk stops at its next entry.
    pub fn reread_recent(&mut self, path: String, home: String, cx: &mut Context<Self>) {
        self.recent_generation += 1;
        let generation = self.recent_generation;
        if let Some(cancelled) = self.recent_cancel.take() {
            cancelled.store(true, Ordering::Relaxed);
        }
        let cancelled = Arc::new(AtomicBool::new(false));
        self.recent_cancel = Some(Arc::clone(&cancelled));
        let read = cx.background_executor().spawn(async move {
            // GUI tests drive Recent through the history reader and publish by bumping history_reads.
            // They also run with the real HOME, so a Home walk would list build artifacts. Keep the walk for the app.
            #[cfg(test)]
            {
                let _ = (&home, &cancelled);
                super::read_history(&path)
            }
            #[cfg(not(test))]
            {
                read_recent(&path, &home, &cancelled)
            }
        });
        cx.spawn(async move |this, cx| {
            let visits = read.await;
            let _ = this.update(cx, |places, cx| {
                if generation != places.recent_generation {
                    return;
                }
                places.recent_cancel = None;
                places.recent_entries = visits;
                places.recent_reads += 1;
                cx.notify();
            });
        })
        .detach();
    }

    /// Stops a Home walk when the pane that requested Recent navigates away.
    pub fn cancel_recent_scan(&mut self) {
        self.recent_generation += 1;
        if let Some(cancelled) = self.recent_cancel.take() {
            cancelled.store(true, Ordering::Relaxed);
        }
    }
}
