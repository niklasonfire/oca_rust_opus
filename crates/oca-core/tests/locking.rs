//! Per-session locking, including the exact sequence AES70.js's conformance suite runs.

mod support;

use oca_core::{
    LockState, Node, ObjectTree, OcaObject, SessionId, METHOD_GET_LOCKABLE, METHOD_GET_LOCK_STATE,
    METHOD_GET_ROLE, METHOD_SET_LOCK_NO_READ_WRITE, METHOD_SET_LOCK_NO_WRITE, METHOD_UNLOCK,
};
use oca_types::{ONo, OcaStatus};
use support::*;

/// The two connections `tests/device/locking.js` opens.
const A: SessionId = SessionId::new(1);
const B: SessionId = SessionId::new(2);

const LOCKABLE: ONo = ONo::new(4096);
const FIXED: ONo = ONo::new(4097);

macro_rules! with_device {
    (|$tree:ident, $sink:ident| $body:block) => {{
        let mut block = TestBlock::root_block();
        let mut lockable = TestSwitch::new(LOCKABLE, "Gain", oca_types::ONO_ROOT_BLOCK, true);
        let mut fixed = TestSwitch::new(FIXED, "Fixed", oca_types::ONO_ROOT_BLOCK, false);
        let mut objects: [&mut dyn OcaObject; 3] = [&mut block, &mut lockable, &mut fixed];
        let mut nodes = [Node::UNSET; 3];
        let mut $tree = ObjectTree::build(&mut nodes, &mut objects).expect("valid device");
        let mut $sink = RecordingSink::default();
        $body
    }};
}

/// Mirrors `.reference/aes70js-testsuite/tests/device/locking.js` step for step.
#[test]
fn conformance_suite_two_connection_sequence() {
    with_device!(|tree, sink| {
        // `if (!(await o.GetLockable())) return;`
        let (status, out) = invoke(&mut tree, &mut sink, A, LOCKABLE, METHOD_GET_LOCKABLE, &[]);
        assert_eq!(status, OcaStatus::Ok);
        assert_eq!(out, vec![0x01]);

        // Both connections see the same role before the lock.
        let (status_a, role_a) = invoke(&mut tree, &mut sink, A, LOCKABLE, METHOD_GET_ROLE, &[]);
        let (status_b, role_b) = invoke(&mut tree, &mut sink, B, LOCKABLE, METHOD_GET_ROLE, &[]);
        assert_eq!((status_a, status_b), (OcaStatus::Ok, OcaStatus::Ok));
        assert_eq!(role_a, role_b);

        // `await o.LockTotal();`
        let (status, _) = invoke(
            &mut tree,
            &mut sink,
            A,
            LOCKABLE,
            METHOD_SET_LOCK_NO_READ_WRITE,
            &[],
        );
        assert_eq!(status, OcaStatus::Ok);

        // `await o.GetRole();` — the holder is unaffected.
        let (status, out) = invoke(&mut tree, &mut sink, A, LOCKABLE, METHOD_GET_ROLE, &[]);
        assert_eq!(status, OcaStatus::Ok);
        assert_eq!(out, role_a);

        // `await o2.GetRole();` — "Calling methods as a second client should return
        // OcaStatus::Locked."  Note this is a *read*: LockNoReadWrite blocks those too.
        let (status, _) = invoke(&mut tree, &mut sink, B, LOCKABLE, METHOD_GET_ROLE, &[]);
        assert_eq!(status, OcaStatus::Locked);

        // `await o.Unlock();`
        let (status, _) = invoke(&mut tree, &mut sink, A, LOCKABLE, METHOD_UNLOCK, &[]);
        assert_eq!(status, OcaStatus::Ok);

        // Both see the same role again, immediately.
        let (status, out) = invoke(&mut tree, &mut sink, B, LOCKABLE, METHOD_GET_ROLE, &[]);
        assert_eq!(status, OcaStatus::Ok);
        assert_eq!(out, role_a);
    });
}

#[test]
fn a_total_lock_blocks_every_method_for_other_sessions() {
    with_device!(|tree, sink| {
        invoke(
            &mut tree,
            &mut sink,
            A,
            LOCKABLE,
            METHOD_SET_LOCK_NO_READ_WRITE,
            &[],
        );

        for method in [
            oca_types::MethodId::new(1, 1), // GetClassIdentification: a read
            METHOD_GET_ROLE,                // a read
            METHOD_GET_LOCK_STATE,          // a read
            METHOD_GET_POSITION,            // a read at level 4
            METHOD_UNLOCK,                  // a write: B may not steal the lock
            METHOD_SET_LOCK_NO_WRITE,       // a write: nor downgrade it
        ] {
            let (status, _) = invoke(&mut tree, &mut sink, B, LOCKABLE, method, &[]);
            assert_eq!(status, OcaStatus::Locked, "method {method}");
        }

        // A method that does not exist also answers Locked rather than disclosing the
        // method table to a session that may not read the object at all.
        let (status, _) = invoke(
            &mut tree,
            &mut sink,
            B,
            LOCKABLE,
            oca_types::MethodId::new(4, 99),
            &[],
        );
        assert_eq!(status, OcaStatus::Locked);

        // Other objects are untouched.
        let (status, _) = invoke(&mut tree, &mut sink, B, FIXED, METHOD_GET_ROLE, &[]);
        assert_eq!(status, OcaStatus::Ok);
    });
}

#[test]
fn a_read_only_lock_lets_other_sessions_read() {
    with_device!(|tree, sink| {
        let (status, _) = invoke(
            &mut tree,
            &mut sink,
            A,
            LOCKABLE,
            METHOD_SET_LOCK_NO_WRITE,
            &[],
        );
        assert_eq!(status, OcaStatus::Ok);

        // B may read...
        let (status, _) = invoke(&mut tree, &mut sink, B, LOCKABLE, METHOD_GET_ROLE, &[]);
        assert_eq!(status, OcaStatus::Ok);
        let (status, out) = invoke(
            &mut tree,
            &mut sink,
            B,
            LOCKABLE,
            METHOD_GET_LOCK_STATE,
            &[],
        );
        assert_eq!(status, OcaStatus::Ok);
        assert_eq!(out, vec![LockState::LockNoWrite.as_u8()]);

        // ...but not write.
        let (status, _) = invoke(
            &mut tree,
            &mut sink,
            B,
            LOCKABLE,
            METHOD_SET_POSITION,
            &[0x00, 0x01],
        );
        assert_eq!(status, OcaStatus::Locked);
        assert!(
            sink.take().is_empty(),
            "a refused setter must raise nothing"
        );

        // The holder still can.
        let (status, _) = invoke(
            &mut tree,
            &mut sink,
            A,
            LOCKABLE,
            METHOD_SET_POSITION,
            &[0x00, 0x01],
        );
        assert_eq!(status, OcaStatus::Ok);
        assert_eq!(sink.take().len(), 1);
    });
}

#[test]
fn the_holder_may_upgrade_and_downgrade_but_others_may_not() {
    with_device!(|tree, sink| {
        invoke(
            &mut tree,
            &mut sink,
            A,
            LOCKABLE,
            METHOD_SET_LOCK_NO_WRITE,
            &[],
        );
        // AES70-1 §26 rule 8: the holder upgrades.
        let (status, _) = invoke(
            &mut tree,
            &mut sink,
            A,
            LOCKABLE,
            METHOD_SET_LOCK_NO_READ_WRITE,
            &[],
        );
        assert_eq!(status, OcaStatus::Ok);
        assert_eq!(
            tree.get(LOCKABLE).unwrap().lock_state(),
            LockState::LockNoReadWrite
        );

        // ...and back down.
        invoke(
            &mut tree,
            &mut sink,
            A,
            LOCKABLE,
            METHOD_SET_LOCK_NO_WRITE,
            &[],
        );
        assert_eq!(
            tree.get(LOCKABLE).unwrap().lock_state(),
            LockState::LockNoWrite
        );

        // A second session cannot take it while it is held.
        let (status, _) = invoke(
            &mut tree,
            &mut sink,
            B,
            LOCKABLE,
            METHOD_SET_LOCK_NO_READ_WRITE,
            &[],
        );
        assert_eq!(status, OcaStatus::Locked);
        assert_eq!(
            tree.get(LOCKABLE).unwrap().lock_state(),
            LockState::LockNoWrite
        );
    });
}

#[test]
fn closing_a_connection_releases_every_lock_it_held() {
    with_device!(|tree, sink| {
        invoke(
            &mut tree,
            &mut sink,
            A,
            LOCKABLE,
            METHOD_SET_LOCK_NO_READ_WRITE,
            &[],
        );
        invoke(
            &mut tree,
            &mut sink,
            A,
            oca_types::ONO_ROOT_BLOCK,
            METHOD_SET_LOCK_NO_WRITE,
            &[],
        );
        let (status, _) = invoke(&mut tree, &mut sink, B, LOCKABLE, METHOD_GET_ROLE, &[]);
        assert_eq!(status, OcaStatus::Locked);

        // Releasing an unrelated session changes nothing.
        assert_eq!(tree.release_session(SessionId::new(99)), 0);
        let (status, _) = invoke(&mut tree, &mut sink, B, LOCKABLE, METHOD_GET_ROLE, &[]);
        assert_eq!(status, OcaStatus::Locked);

        // A's connection drops: both of its locks go.
        assert_eq!(tree.release_session(A), 2);
        assert_eq!(tree.get(LOCKABLE).unwrap().lock_state(), LockState::NoLock);
        assert_eq!(
            tree.get(oca_types::ONO_ROOT_BLOCK).unwrap().lock_state(),
            LockState::NoLock
        );

        let (status, _) = invoke(&mut tree, &mut sink, B, LOCKABLE, METHOD_GET_ROLE, &[]);
        assert_eq!(status, OcaStatus::Ok);

        // Idempotent.
        assert_eq!(tree.release_session(A), 0);

        // And B can now take the lock itself.
        let (status, _) = invoke(
            &mut tree,
            &mut sink,
            B,
            LOCKABLE,
            METHOD_SET_LOCK_NO_READ_WRITE,
            &[],
        );
        assert_eq!(status, OcaStatus::Ok);
        let (status, _) = invoke(&mut tree, &mut sink, A, LOCKABLE, METHOD_GET_ROLE, &[]);
        assert_eq!(status, OcaStatus::Locked);
    });
}

#[test]
fn a_non_lockable_object_answers_not_implemented() {
    with_device!(|tree, sink| {
        // The suite skips an object whose GetLockable is false; it must still answer.
        let (status, out) = invoke(&mut tree, &mut sink, A, FIXED, METHOD_GET_LOCKABLE, &[]);
        assert_eq!(status, OcaStatus::Ok);
        assert_eq!(out, vec![0x00]);

        for method in [
            METHOD_SET_LOCK_NO_READ_WRITE,
            METHOD_SET_LOCK_NO_WRITE,
            METHOD_UNLOCK,
        ] {
            let (status, _) = invoke(&mut tree, &mut sink, A, FIXED, method, &[]);
            assert_eq!(status, OcaStatus::NotImplemented, "method {method}");
        }

        // No lock was taken, so a second session is unaffected.
        let (status, _) = invoke(&mut tree, &mut sink, B, FIXED, METHOD_GET_ROLE, &[]);
        assert_eq!(status, OcaStatus::Ok);
        assert_eq!(tree.get(FIXED).unwrap().lock_state(), LockState::NoLock);
    });
}
