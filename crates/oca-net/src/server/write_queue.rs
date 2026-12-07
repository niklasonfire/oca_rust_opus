//! Bounded outbound TCP buffers. The writer releases the lock before socket I/O.

use std::collections::VecDeque;
use std::sync::{Condvar, Mutex};

/// Small PDUs share a buffer up to this limit. A larger PDU gets its own buffer.
const WRITE_BATCH_BYTES: usize = 8 * 1024;

#[derive(Debug, Default)]
struct PendingWrites {
    batches: VecDeque<Vec<u8>>,
    closed: bool,
}

#[derive(Debug)]
pub(super) struct WriteQueue {
    batches_limit: usize,
    pending: Mutex<PendingWrites>,
    ready: Condvar,
}

impl WriteQueue {
    pub(super) fn new(batches_limit: usize) -> Self {
        Self {
            batches_limit,
            pending: Mutex::new(PendingWrites::default()),
            ready: Condvar::new(),
        }
    }

    /// Appends a complete PDU to the FIFO. Coalescing on enqueue lets even an unscheduled
    /// writer absorb a burst of small replies and notifications in a few queue slots.
    pub(super) fn push(&self, pdu: &[u8]) -> bool {
        let Ok(mut pending) = self.pending.lock() else {
            return false;
        };
        if pending.closed {
            return false;
        }

        if let Some(tail) = pending
            .batches
            .back_mut()
            .filter(|tail| pdu.len() <= WRITE_BATCH_BYTES.saturating_sub(tail.len()))
        {
            tail.extend_from_slice(pdu);
        } else if pending.batches.len() < self.batches_limit {
            pending.batches.push_back(pdu.to_vec());
        } else {
            return false;
        }
        drop(pending);
        self.ready.notify_one();
        true
    }

    /// Waits for data or connection teardown on the writer thread.
    pub(super) fn pop(&self) -> Option<Vec<u8>> {
        let pending = self.pending.lock().ok()?;
        let mut pending = self
            .ready
            .wait_while(pending, |pending| {
                pending.batches.is_empty() && !pending.closed
            })
            .ok()?;
        pending.batches.pop_front()
    }

    /// Discards queued bytes and wakes a writer waiting on an empty queue.
    pub(super) fn close(&self) {
        if let Ok(mut pending) = self.pending.lock() {
            pending.closed = true;
            pending.batches.clear();
        }
        self.ready.notify_one();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_full_queue_still_coalesces_small_pdus_until_the_batch_fills() {
        let queue = WriteQueue::new(1);
        let first = [1; WRITE_BATCH_BYTES - 2];
        assert!(queue.push(&first));
        assert!(queue.push(&[2, 3]));
        assert!(!queue.push(&[4]));
        assert_eq!(queue.pop().unwrap(), [first.as_slice(), &[2, 3]].concat());
    }

    #[test]
    fn a_large_pdu_uses_one_slot_and_close_discards_pending_writes() {
        let queue = WriteQueue::new(1);
        assert!(queue.push(&[1; WRITE_BATCH_BYTES + 1]));
        assert!(!queue.push(&[2]));
        queue.close();
        assert_eq!(queue.pop(), None);
        assert!(!queue.push(&[3]));
    }
}
