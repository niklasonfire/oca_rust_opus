# OCA stack glossary

Vocabulary for the AES70 Device stack and its conformance tests.

## Vocabulary

| Term | Meaning |
| --- | --- |
| **OCA** | Open Control Architecture. AES70 is its standardisation. |
| **OCC** | OCA Class Structure — the class tree every device exposes (AES70-2). |
| **OCP.1** | The TCP/IP binary protocol carrying OCA (AES70-3). |
| **Device** | An AES70 server that presents a tree of control objects. |
| **Device runtime** | A running instance of a Device that serves Controller sessions. |
| **Controller** | An AES70 client that discovers or interacts with a Device. |
| **Controller session** | One Controller connection to a Device. |
| **ONo** | Object Number. `u32`, unique per device, nonzero. 1–4095 reserved. |
| **Root Block** | The `OcaBlock` at ONo 100 containing every application object. |
| **Manager** | Singleton object at a fixed reserved ONo (DeviceManager=1, SubscriptionManager=4, …). |
| **Action object** | A non-manager object: worker (`OcaActuator`/`OcaSensor`) or agent. |
| **ClassID** | Lineage key, e.g. `1.1.1.4` = `OcaSwitch`. Encodes inheritance path. |
| **DefLevel** | Depth in the class tree at which a property/method/event is *defined*. |
| **PropertyID / MethodID** | `(DefLevel, Index)` pair. Identity of a member on the wire. |
| **EV1 / EV2** | Notification generations. EV2 (`Notification2`, PDU type 5) is current. |
| **Role** | Human-readable name of an object within its block. Empty is reserved for the root block. |
| **Generated tree** | An object tree produced from a device description before the Device starts. |
| **Derived buffer** | A buffer whose capacity follows from the generated tree. |
| **Golden trace** | The normalized reference record of commands, responses, and notifications used for conformance comparisons. |
| **Embedded seam** | The interface through which an embedded host runs a Device and exchanges protocol data. |
| **Raw event log** | An unnormalized record of commands and outbound PDUs in emission order. |
| **Canned exchange** | A fixed sequence of protocol inputs and timestamps with expected outputs. |
| **Zephyr conformance run** | A run of the Device conformance suite against a Device running under Zephyr. |
| **Buffer margin** | The remaining capacity between the largest observed incoming PDU and the configured session PDU budget. |
| **Interactive Zephyr run** | A Zephyr Device run for manual Controller testing. |
| **Trace equivalence** | Agreement between normalized traces on command outcomes and their associated outputs. |
| **Property backing** | The source of a property value whose state is managed outside the Device object. |
| **Deferred property command** | A Controller Get or Set whose outcome is supplied later by its property backing. |
| **Completion ticket** | The single-use capability for completing one deferred property command. |
| **External property change** | A change originating outside a Controller Set, such as a sensor reading or a hardware control change. |
