//! During a parallel read, earlier entries are immutable and private tails
//! are appended in request order. Ordinary loop execution owns plain vectors.
use std::ops::{Deref, DerefMut};
use std::sync::{Arc, OnceLock};

#[derive(Debug)]
struct Prefix<T> {
    values: Arc<Vec<T>>,
    // A consumer needing the whole contiguous slice *after* a local append
    // may materialize it. Never reuse that view across mutations or forks.
    contiguous: OnceLock<Vec<T>>,
}

#[derive(Debug)]
pub(crate) struct ReadHistory<T> {
    prefix: Option<Box<Prefix<T>>>,
    tail: Vec<T>,
}

impl<T> From<Vec<T>> for ReadHistory<T> {
    fn from(tail: Vec<T>) -> Self {
        Self { prefix: None, tail }
    }
}

impl<T> Default for ReadHistory<T> {
    fn default() -> Self {
        Vec::new().into()
    }
}

impl<T: Clone> Clone for ReadHistory<T> {
    fn clone(&self) -> Self {
        Self {
            prefix: self.prefix.as_ref().map(|p| {
                Box::new(Prefix {
                    values: Arc::clone(&p.values),
                    contiguous: OnceLock::new(),
                })
            }),
            tail: self.tail.clone(),
        }
    }
}

impl<T: Clone> ReadHistory<T> {
    fn freeze(&mut self) {
        self.thaw();
        if !self.tail.is_empty() {
            self.prefix = Some(Box::new(Prefix {
                values: Arc::new(std::mem::take(&mut self.tail)),
                contiguous: OnceLock::new(),
            }));
        }
    }

    fn thaw(&mut self) {
        if let Some(prefix) = self.prefix.take() {
            // After the join the parent normally owns the last reference.
            // An arbitrary mutation while shared instead copies on write.
            if let Some(joined) = prefix.contiguous.into_inner() {
                self.tail = joined;
            } else {
                let mut values = Arc::unwrap_or_clone(prefix.values);
                values.append(&mut self.tail);
                self.tail = values;
            }
        }
    }

    pub(crate) fn push(&mut self, item: T) {
        if let Some(prefix) = &mut self.prefix {
            prefix.contiguous.take();
        }
        self.tail.push(item);
    }

    pub(crate) fn len(&self) -> usize {
        self.tail.len() + self.prefix.as_ref().map_or(0, |p| p.values.len())
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.len() == 0
    }

    pub(super) fn append_since(&mut self, base: &Self, child: &Self) {
        let n = base.len();
        if let Some(prefix) = &child.prefix {
            if prefix.values.len() == n {
                self.extend(child.tail.iter().cloned());
                return;
            }
        }
        self.extend(child.iter().skip(n).cloned());
    }
}

impl<T> Extend<T> for ReadHistory<T> {
    fn extend<I: IntoIterator<Item = T>>(&mut self, items: I) {
        if let Some(prefix) = &mut self.prefix {
            prefix.contiguous.take();
        }
        self.tail.extend(items);
    }
}
impl<T: Clone> Deref for ReadHistory<T> {
    type Target = Vec<T>;
    fn deref(&self) -> &Vec<T> {
        match &self.prefix {
            None => &self.tail,
            Some(p) if self.tail.is_empty() => &p.values,
            Some(p) => p
                .contiguous
                .get_or_init(|| p.values.iter().chain(&self.tail).cloned().collect()),
        }
    }
}
impl<T: Clone> DerefMut for ReadHistory<T> {
    fn deref_mut(&mut self) -> &mut Vec<T> {
        self.thaw();
        &mut self.tail
    }
}
impl<'a, T: Clone> IntoIterator for &'a ReadHistory<T> {
    type Item = &'a T;
    type IntoIter = std::slice::Iter<'a, T>;
    fn into_iter(self) -> Self::IntoIter {
        self.iter()
    }
}
impl<T: Clone + serde::Serialize> serde::Serialize for ReadHistory<T> {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        self.as_slice().serialize(s)
    }
}

impl super::LoopState {
    pub(super) fn read_baseline(&mut self) -> Self {
        self.history_compact.freeze();
        self.subtask_results.freeze();
        self.executed_step_results.freeze();
        self.task_observations.freeze();
        self.clone()
    }

    pub(super) fn complete_read_batch(&mut self) {
        self.history_compact.thaw();
        self.subtask_results.thaw();
        self.executed_step_results.thaw();
        self.task_observations.thaw();
    }
}

#[cfg(test)]
#[path = "read_history_tests.rs"]
mod tests;
