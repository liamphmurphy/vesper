//! Geometry belongs to a tab, PTYs to the window. Only launch information,
//! layout and labels survive a close, never a child handle or its output.
use crate::{Launch, SessionId, Sessions, Status, dimensions};
use anyhow::{Result, ensure};
use std::collections::HashMap;

#[derive(Clone, Debug)]
pub enum Pane {
    Shell(SessionId),
    Split {
        down: bool,
        fraction: f32,
        first: Box<Pane>,
        second: Box<Pane>,
    },
}

impl Pane {
    pub fn leaves(&self) -> Vec<SessionId> {
        let mut leaves = vec![];
        self.visit(&mut |id| leaves.push(id));
        leaves
    }

    fn visit(&self, f: &mut impl FnMut(SessionId)) {
        match self {
            Self::Shell(id) => f(*id),
            Self::Split { first, second, .. } => {
                first.visit(f);
                second.visit(f);
            }
        }
    }

    fn edit(&mut self, f: &mut impl FnMut(&mut SessionId)) {
        match self {
            Self::Shell(id) => f(id),
            Self::Split { first, second, .. } => {
                first.edit(f);
                second.edit(f);
            }
        }
    }

    fn split(&mut self, target: SessionId, new: SessionId, down: bool) -> bool {
        match self {
            Self::Shell(id) if *id == target => {
                *self = Self::Split {
                    down,
                    fraction: 0.5,
                    first: Box::new(Self::Shell(target)),
                    second: Box::new(Self::Shell(new)),
                };
                true
            }
            Self::Shell(_) => false,
            Self::Split { first, second, .. } => {
                first.split(target, new, down) || second.split(target, new, down)
            }
        }
    }

    fn remove(&mut self, target: SessionId) {
        if let Self::Split { first, second, .. } = self {
            if matches!(**first, Self::Shell(id) if id == target) {
                *self = *second.clone();
            } else if matches!(**second, Self::Shell(id) if id == target) {
                *self = *first.clone();
            } else {
                first.remove(target);
                second.remove(target);
            }
        }
    }

    pub fn resize(&mut self, path: &[bool], ratio: f32) {
        if let Self::Split {
            first,
            second,
            fraction,
            ..
        } = self
        {
            match path.split_first() {
                Some((true, rest)) => second.resize(rest, ratio),
                Some((false, rest)) => first.resize(rest, ratio),
                None if ratio.is_finite() => *fraction = ratio.clamp(0.1, 0.9),
                _ => {}
            }
        }
    }
}

#[derive(Clone)]
pub struct Tab {
    pub id: usize,
    pub name: Option<String>,
    pub pinned: bool,
    pub color: Option<usize>,
    pub layout: Pane,
    pub focus: SessionId,
    pub launch: Launch,
}

impl Tab {
    pub fn title(&self, sessions: &Sessions) -> String {
        if let Some(name) = &self.name {
            return name.clone();
        }
        let title = sessions
            .get(self.focus)
            .map(|s| {
                s.inspect(|g| {
                    g.title
                        .chars()
                        .filter(|c| {
                            !c.is_control()
                                && !matches!(c,'\u{202a}'..='\u{202e}'|'\u{2066}'..='\u{2069}')
                        })
                        .take(80)
                        .collect::<String>()
                })
            })
            .unwrap_or_default();
        if title.trim().is_empty() {
            format!(
                "{} {}",
                self.launch
                    .local()
                    .and_then(|h| h.shell.file_name())
                    .and_then(|s| s.to_str())
                    .unwrap_or("Shell"),
                self.id
            )
        } else {
            title
        }
    }

    pub fn focus_next(&mut self, backwards: bool) {
        let ids = self.layout.leaves();
        let i = ids.iter().position(|id| *id == self.focus).unwrap();
        self.focus = ids[(i + if backwards { ids.len() - 1 } else { 1 }) % ids.len()];
    }

    pub fn swap(&mut self, a: SessionId, b: SessionId) {
        let ids = self.layout.leaves();
        if ids.contains(&a) && ids.contains(&b) {
            self.layout.edit(&mut |id| {
                if *id == a {
                    *id = b;
                } else if *id == b {
                    *id = a;
                }
            });
            self.focus = a;
        }
    }
}

/// Snapshot the exact launch IDs when prompting. A delayed confirmation
/// must never close a replacement shell, or extra panes created since.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Target {
    pub tab: usize,
    pub panes: Vec<SessionId>,
    whole: bool,
}

#[derive(Default)]
pub struct Tabs {
    pub sessions: Sessions,
    items: Vec<Tab>,
    active: usize,
    next: usize,
    closed: Vec<Tab>,
}

impl Tabs {
    pub fn disconnect_service(&mut self) {
        self.closed
            .retain(|tab| !matches!(tab.launch, Launch::Remote { .. }));
        let active = self.current().map(|t| t.id);
        self.items.retain(|tab| {
            if matches!(tab.launch, Launch::Remote { .. }) {
                for id in tab.layout.leaves() {
                    self.sessions.confirm_close(id);
                }
                false
            } else {
                true
            }
        });
        self.active = self
            .items
            .iter()
            .position(|t| Some(t.id) == active)
            .unwrap_or_default();
    }
    pub fn items(&self) -> &[Tab] {
        &self.items
    }
    pub fn current(&self) -> Option<&Tab> {
        self.items.get(self.active)
    }
    pub fn current_mut(&mut self) -> Option<&mut Tab> {
        self.items.get_mut(self.active)
    }
    pub fn index(&self) -> usize {
        self.active
    }
    pub fn select(&mut self, i: usize) {
        if i < self.items.len() {
            self.active = i;
        }
    }
    pub fn open(&mut self, host: impl Into<Launch>) -> Result<()> {
        let host = host.into();
        let focus = self.sessions.open(host.clone(), dimensions(96, 16))?;
        self.next += 1;
        self.active = self.items.len();
        self.items.push(Tab {
            id: self.next,
            name: None,
            pinned: false,
            color: None,
            layout: Pane::Shell(focus),
            focus,
            launch: host,
        });
        Ok(())
    }
    pub fn reorder(&mut self, from: usize, to: usize) {
        if from >= self.items.len() || to >= self.items.len() {
            return;
        }
        let active = self.items[self.active].id;
        let tab = self.items.remove(from);
        let boundary = self.items.partition_point(|t| t.pinned);
        let to = if tab.pinned {
            to.min(boundary)
        } else {
            to.max(boundary)
        };
        self.items.insert(to, tab);
        self.active = self.items.iter().position(|t| t.id == active).unwrap();
    }
    pub fn pin(&mut self) {
        if let Some(t) = self.current_mut() {
            t.pinned = !t.pinned;
            self.reorder(self.active, self.active);
        }
    }
    pub fn split(&mut self, down: bool) -> Result<()> {
        let Some(t) = self.items.get_mut(self.active) else {
            return Ok(());
        };
        let new = self.sessions.open(t.launch.clone(), dimensions(80, 12))?;
        t.layout.split(t.focus, new, down);
        t.focus = new;
        Ok(())
    }
    pub fn restart(&mut self) -> Result<()> {
        let Some(t) = self.items.get_mut(self.active) else {
            return Ok(());
        };
        let old = t.focus;
        t.focus = self.sessions.restart(old)?;
        t.layout.edit(&mut |id| {
            if *id == old {
                *id = t.focus
            }
        });
        Ok(())
    }

    pub fn target(&self, whole: bool) -> Option<Target> {
        let tab = self.current()?;
        let all = tab.layout.leaves();
        let whole = whole || all.len() == 1;
        Some(Target {
            tab: tab.id,
            panes: if whole { all } else { vec![tab.focus] },
            whole,
        })
    }
    pub fn running(&self, target: &Target) -> usize {
        target
            .panes
            .iter()
            .filter(|id| {
                self.sessions
                    .get(**id)
                    .is_some_and(|s| s.status() == Status::Running)
            })
            .count()
    }
    pub fn running_all(&self) -> usize {
        self.items
            .iter()
            .flat_map(|tab| tab.layout.leaves())
            .filter(|id| {
                self.sessions
                    .get(*id)
                    .is_some_and(|s| s.status() == Status::Running)
            })
            .count()
    }
    pub fn close_all(&mut self) {
        let tabs = std::mem::take(&mut self.items);
        self.active = 0;
        for tab in tabs {
            for id in tab.layout.leaves() {
                self.sessions.confirm_close(id);
            }
            self.closed.push(tab);
        }
    }
    pub fn close(&mut self, target: &Target) -> Result<()> {
        ensure!(
            self.target(target.whole).as_ref() == Some(target),
            "Terminal changed. Review the panes and try again."
        );
        if target.whole {
            self.closed.push(self.items.remove(self.active));
            self.active = self.active.min(self.items.len().saturating_sub(1));
        } else {
            let tab = &mut self.items[self.active];
            let id = tab.focus;
            tab.focus_next(false);
            tab.layout.remove(id);
        }
        for id in &target.panes {
            self.sessions.confirm_close(*id);
        }
        Ok(())
    }
    pub fn can_reopen(&self) -> bool {
        !self.closed.is_empty()
    }
    pub fn reopen(&mut self) -> Result<()> {
        let Some(mut tab) = self.closed.last().cloned() else {
            return Ok(());
        };
        let mut launched = HashMap::new();
        for old in tab.layout.leaves() {
            match self.sessions.open(tab.launch.clone(), dimensions(96, 16)) {
                Ok(new) => {
                    launched.insert(old, new);
                }
                Err(e) => {
                    for id in launched.into_values() {
                        self.sessions.confirm_close(id);
                    }
                    return Err(e);
                }
            }
        }
        self.closed.pop();
        tab.focus = launched[&tab.focus];
        tab.layout.edit(&mut |id| *id = launched[id]);
        self.active = if tab.pinned {
            self.items.partition_point(|t| t.pinned)
        } else {
            self.items.len()
        };
        self.items.insert(self.active, tab);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::HostShell;
    fn launch(dir: &tempfile::TempDir) -> HostShell {
        HostShell {
            shell: "/bin/sh".into(),
            home: dir.path().into(),
            cwd: dir.path().into(),
        }
    }

    #[test]
    fn tab_focus_order_and_split_restore() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let mut t = Tabs::default();
        t.open(launch(&tmp))?;
        let a = t.current().unwrap().focus;
        t.split(false)?;
        let b = t.current().unwrap().focus;
        t.split(true)?;
        let c = t.current().unwrap().focus;
        t.current_mut().unwrap().swap(a, c);
        t.current_mut().unwrap().layout.resize(&[true], 0.67);
        t.current_mut().unwrap().name = Some("Tests".into());
        let old = t.target(true).unwrap();
        assert_eq!(old.panes, [c, b, a]);
        t.open(launch(&tmp))?;
        let other = t.current().unwrap().focus;
        t.pin();
        t.reorder(0, 1);
        assert_eq!(t.index(), 0);
        assert!(t.close(&old).is_err());
        t.select(1);
        assert_eq!(t.current().unwrap().focus, a);
        assert_eq!(t.running(&old), 3);
        t.close(&old)?;
        assert!(t.sessions.get(a).is_none());
        t.reopen()?;
        assert!(t.close(&old).is_err());
        let tab = t.current().unwrap();
        assert_eq!(tab.title(&t.sessions), "Tests");
        assert_eq!(tab.layout.leaves()[2], tab.focus);
        assert!(
            matches!(&tab.layout,Pane::Split{down:false,second,..} if matches!(**second,Pane::Split{down:true,fraction:0.67,..}))
        );
        let pane = t.target(false).unwrap();
        t.close(&pane)?;
        assert_eq!(t.current().unwrap().layout.leaves().len(), 2);
        assert!(t.sessions.get(other).is_some());
        Ok(())
    }

    #[test]
    fn failed_reopen_retains_history_and_live_focus() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let mut t = Tabs::default();
        t.open(launch(&tmp))?;
        let active = t.current().unwrap().focus;
        let mut missing = launch(&tmp);
        missing.cwd = tmp.path().join("gone");
        std::fs::create_dir(&missing.cwd)?;
        t.open(missing.clone())?;
        t.close(&t.target(true).unwrap())?;
        std::fs::remove_dir(&missing.cwd)?;
        assert!(t.reopen().is_err());
        assert!(t.can_reopen());
        assert_eq!(t.current().unwrap().focus, active);
        std::fs::create_dir(&missing.cwd)?;
        t.reopen()?;
        assert_eq!(t.items().len(), 2);
        assert_eq!(t.running_all(), 2);
        t.close_all();
        assert!(t.items().is_empty());
        assert_eq!(t.running_all(), 0);
        assert!(t.can_reopen());
        Ok(())
    }
}
