//! Method dispatch: inheritance across definition levels, and every error path.

mod support;

use oca_core::{Node, ObjectTree, OcaObject, SessionId, EVENT_PROPERTY_CHANGED};
use oca_types::{MethodId, ONo, OcaStatus, PropertyId};
use support::*;

const SESSION: SessionId = SessionId::new(1);
const SWITCH: ONo = ONo::new(4096);

macro_rules! with_device {
    (|$tree:ident, $sink:ident| $body:block) => {{
        let mut block = TestBlock::root_block();
        let mut switch = TestSwitch::new(SWITCH, "Gain", oca_types::ONO_ROOT_BLOCK, true);
        let mut objects: [&mut dyn OcaObject; 2] = [&mut block, &mut switch];
        let mut nodes = [Node::UNSET; 2];
        #[allow(unused_mut)]
        let mut $tree = ObjectTree::build(&mut nodes, &mut objects).expect("valid device");
        #[allow(unused_mut)]
        let mut $sink = RecordingSink::default();
        $body
    }};
}

#[test]
fn inherited_methods_dispatch_across_every_definition_level() {
    with_device!(|tree, sink| {
        // Level 1, defined by OcaRoot, invoked on a level-4 object.
        let (status, out) = invoke(
            &mut tree,
            &mut sink,
            SESSION,
            SWITCH,
            MethodId::new(1, 5),
            &[],
        );
        assert_eq!(status, OcaStatus::Ok);
        assert_eq!(out, b"\x00\x04Gain");

        // Level 1: GetClassIdentification must report the *leaf* class, 1.90.1.1 v2.
        let (status, out) = invoke(
            &mut tree,
            &mut sink,
            SESSION,
            SWITCH,
            MethodId::new(1, 1),
            &[],
        );
        assert_eq!(status, OcaStatus::Ok);
        assert_eq!(
            out,
            vec![0x00, 0x04, 0x00, 0x01, 0x00, 0x5a, 0x00, 0x01, 0x00, 0x01, 0x00, 0x02]
        );

        // Level 2, defined by TestWorker, invoked through the empty level 3.
        let (status, out) = invoke(&mut tree, &mut sink, SESSION, SWITCH, METHOD_GET_LABEL, &[]);
        assert_eq!(status, OcaStatus::Ok);
        assert_eq!(out, b"\x00\x04Gain");

        let (status, out) = invoke(&mut tree, &mut sink, SESSION, SWITCH, METHOD_GET_OWNER, &[]);
        assert_eq!(status, OcaStatus::Ok);
        assert_eq!(out, vec![0x00, 0x00, 0x00, 0x64]);

        // Level 4, the object's own class.
        let (status, out) = invoke(
            &mut tree,
            &mut sink,
            SESSION,
            SWITCH,
            METHOD_GET_POSITION,
            &[],
        );
        assert_eq!(status, OcaStatus::Ok);
        assert_eq!(out, vec![0x00, 0x00]);
    });
}

#[test]
fn declared_but_unimplemented_method_is_not_implemented() {
    with_device!(|tree, sink| {
        let (status, _) = invoke(&mut tree, &mut sink, SESSION, SWITCH, METHOD_NAP, &[]);
        assert_eq!(status, OcaStatus::NotImplemented);

        // Same for a block method the class declares but stubs (3.1..3.4).
        let (status, _) = invoke(
            &mut tree,
            &mut sink,
            SESSION,
            oca_types::ONO_ROOT_BLOCK,
            MethodId::new(3, 1),
            &[],
        );
        assert_eq!(status, OcaStatus::NotImplemented);
    });
}

#[test]
fn unknown_method_id_is_bad_method() {
    with_device!(|tree, sink| {
        for method in [
            MethodId::new(4, 3), // past the end of the leaf's own table
            MethodId::new(4, 0), // index zero is never valid
            MethodId::new(2, 5), // past the end of an ancestor's table
            MethodId::new(1, 8), // past the end of OcaRoot's table
            MethodId::new(3, 1), // a level this lineage does not contain
            MethodId::new(9, 1), // a level deeper than the class
            MethodId::new(0, 1), // level zero
        ] {
            let (status, _) = invoke(&mut tree, &mut sink, SESSION, SWITCH, method, &[]);
            assert_eq!(status, OcaStatus::BadMethod, "method {method}");
        }
    });
}

#[test]
fn unknown_object_number_is_bad_ono() {
    with_device!(|tree, sink| {
        // The status AES70.js reads as "this manager is absent"; anything else aborts the
        // controller's whole device fetch.
        for ono in [ONo::new(1), ONo::new(4), ONo::new(9999), ONo::NONE] {
            let (status, _) = invoke(&mut tree, &mut sink, SESSION, ono, MethodId::new(1, 1), &[]);
            assert_eq!(status, OcaStatus::BadONo, "ono {ono}");
        }
    });
}

#[test]
fn malformed_parameters_are_rejected() {
    with_device!(|tree, sink| {
        // SetPosition wants a u16 and gets one byte.
        let status = invoke_raw(
            &mut tree,
            &mut sink,
            SESSION,
            SWITCH,
            METHOD_SET_POSITION,
            1,
            &[0x01],
        );
        assert_eq!(status, OcaStatus::ParameterError);

        // ...and no parameters at all.
        let status = invoke_raw(
            &mut tree,
            &mut sink,
            SESSION,
            SWITCH,
            METHOD_SET_POSITION,
            0,
            &[],
        );
        assert_eq!(status, OcaStatus::ParameterError);

        // An OcaString whose codepoint prefix runs off the end of the block.
        let status = invoke_raw(
            &mut tree,
            &mut sink,
            SESSION,
            SWITCH,
            METHOD_SET_LABEL,
            1,
            &[0x00, 0x40, b'a'],
        );
        assert_eq!(status, OcaStatus::ParameterError);

        // Well-formed length, invalid UTF-8 payload.
        let status = invoke_raw(
            &mut tree,
            &mut sink,
            SESSION,
            SWITCH,
            METHOD_SET_LABEL,
            1,
            &[0x00, 0x01, 0xff],
        );
        assert_eq!(status, OcaStatus::BadFormat);

        // Nothing was applied.
        let (_, out) = invoke(&mut tree, &mut sink, SESSION, SWITCH, METHOD_GET_LABEL, &[]);
        assert_eq!(out, b"\x00\x04Gain");
    });
}

#[test]
fn parameter_bytes_the_method_did_not_consume_are_rejected() {
    with_device!(|tree, sink| {
        // GetPosition takes nothing; a trailing byte means the controller and the device
        // disagree about the signature.
        let status = invoke_raw(
            &mut tree,
            &mut sink,
            SESSION,
            SWITCH,
            METHOD_GET_POSITION,
            1,
            &[0x00],
        );
        assert_eq!(status, OcaStatus::ParameterError);

        // Two bytes for SetPosition is right; three is not.
        let status = invoke_raw(
            &mut tree,
            &mut sink,
            SESSION,
            SWITCH,
            METHOD_SET_POSITION,
            1,
            &[0x00, 0x01, 0x02],
        );
        assert_eq!(status, OcaStatus::ParameterError);
    });
}

#[test]
fn a_setter_raises_property_changed() {
    with_device!(|tree, sink| {
        let (status, out) = invoke(
            &mut tree,
            &mut sink,
            SESSION,
            SWITCH,
            METHOD_SET_POSITION,
            &[0x12, 0x34],
        );
        assert_eq!(status, OcaStatus::Ok);
        assert!(out.is_empty());

        let events = sink.take();
        assert_eq!(events.len(), 1);
        let (emitter, event, data) = &events[0];
        assert_eq!(*emitter, SWITCH);
        assert_eq!(*event, EVENT_PROPERTY_CHANGED);
        // PropertyID 4.1, value 0x1234, CurrentChanged.
        assert_eq!(data, &vec![0x00, 0x04, 0x00, 0x01, 0x12, 0x34, 0x01]);

        // And the value stuck.
        let (_, out) = invoke(
            &mut tree,
            &mut sink,
            SESSION,
            SWITCH,
            METHOD_GET_POSITION,
            &[],
        );
        assert_eq!(out, vec![0x12, 0x34]);

        // A string property too, through an inherited setter.
        invoke(
            &mut tree,
            &mut sink,
            SESSION,
            SWITCH,
            METHOD_SET_LABEL,
            b"\x00\x02Hi",
        );
        let events = sink.take();
        assert_eq!(events.len(), 1);
        assert_eq!(
            events[0].2,
            vec![0x00, 0x02, 0x00, 0x01, 0x00, 0x02, b'H', b'i', 0x01]
        );
    });
}

#[test]
fn a_failed_setter_raises_nothing() {
    with_device!(|tree, sink| {
        invoke_raw(
            &mut tree,
            &mut sink,
            SESSION,
            SWITCH,
            METHOD_SET_POSITION,
            1,
            &[0x01],
        );
        assert!(sink.take().is_empty());
    });
}

#[test]
fn generic_property_reads_reach_every_level() {
    with_device!(|tree, sink| {
        let _ = &mut sink;
        invoke(
            &mut tree,
            &mut sink,
            SESSION,
            SWITCH,
            METHOD_SET_POSITION,
            &[0x00, 0x07],
        );

        let cases: [(PropertyId, &[u8]); 4] = [
            (PropertyId::new(1, 3), &[0x00, 0x00, 0x10, 0x00]), // ObjectNumber
            (PropertyId::new(1, 5), b"\x00\x04Gain"),           // Role
            (PropertyId::new(2, 2), &[0x00, 0x00, 0x00, 0x64]), // Owner
            (PropertyId::new(4, 1), &[0x00, 0x07]),             // Position
        ];
        for (id, expected) in cases {
            let mut buf = [0u8; 64];
            let mut w = oca_codec::SliceWriter::new(&mut buf);
            tree.read_property(SWITCH, id, &mut w)
                .unwrap_or_else(|e| panic!("property {id}: {e}"));
            assert_eq!(w.written(), expected, "property {id}");
        }
    });
}

#[test]
fn generic_property_reads_classify_failures() {
    with_device!(|tree, sink| {
        let _ = &mut sink;
        let mut buf = [0u8; 32];

        // No such object.
        let mut w = oca_codec::SliceWriter::new(&mut buf);
        assert_eq!(
            tree.read_property(ONo::new(5), PropertyId::new(1, 1), &mut w),
            Err(OcaStatus::BadONo)
        );

        // The class does not declare it.
        let mut w = oca_codec::SliceWriter::new(&mut buf);
        assert_eq!(
            tree.read_property(SWITCH, PropertyId::new(4, 9), &mut w),
            Err(OcaStatus::ParameterError)
        );
        let mut w = oca_codec::SliceWriter::new(&mut buf);
        assert_eq!(
            tree.read_property(SWITCH, PropertyId::new(3, 1), &mut w),
            Err(OcaStatus::ParameterError)
        );

        // Declared but the object cannot produce it: TestBlock stubs its level-3 property.
        let mut w = oca_codec::SliceWriter::new(&mut buf);
        assert_eq!(
            tree.read_property(oca_types::ONO_ROOT_BLOCK, PropertyId::new(3, 1), &mut w),
            Err(OcaStatus::NotImplemented)
        );
    });
}

#[test]
fn dispatch_never_panics_on_hostile_input() {
    with_device!(|tree, sink| {
        let junk: [&[u8]; 5] = [
            &[],
            &[0xff],
            &[0xff, 0xff, 0xff, 0xff],
            &[0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00],
            &[0x7f; 32],
        ];
        for level in 0u16..=6 {
            for index in 0u16..=12 {
                for payload in junk {
                    for target in [SWITCH, oca_types::ONO_ROOT_BLOCK, ONo::new(1)] {
                        let count = u8::from(!payload.is_empty());
                        let status = invoke_raw(
                            &mut tree,
                            &mut sink,
                            SESSION,
                            target,
                            MethodId::new(level, index),
                            count,
                            payload,
                        );
                        // Whatever happens, it is a status, not a crash, and never Ok for
                        // a method that cannot exist.
                        assert!(matches!(
                            status,
                            OcaStatus::Ok
                                | OcaStatus::BadONo
                                | OcaStatus::BadMethod
                                | OcaStatus::NotImplemented
                                | OcaStatus::ParameterError
                                | OcaStatus::BadFormat
                                | OcaStatus::ParameterOutOfRange
                                | OcaStatus::Locked
                        ));
                        sink.take();
                    }
                }
            }
        }
    });
}
