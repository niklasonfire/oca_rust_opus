#!/usr/bin/env python3
"""Build the Stack's supported wire datatypes from pinned AES70 model inputs.

The inventory keeps the existing codec surface focused. Only names, scalar
enum values, field order and wire types are emitted. Keep the two official
reference files in the local reference directory.
"""
from __future__ import annotations

import argparse
import hashlib
import json
from pathlib import Path
import re
import xml.etree.ElementTree as ET

ROOT = Path(__file__).resolve().parent.parent
NAMESPACES = {
    "uml": "http://schema.omg.org/spec/UML/2.1",
    "xmi": "http://schema.omg.org/spec/XMI/2.1",
}
XMI = "{" + NAMESPACES["xmi"] + "}"
OCC_DOCS = "https://docs.deuso.de/AES70-OCC/Data%20Types/"
TECHSITE = (
    "https://github.com/OCAAlliance/ocaalliance.github.io/blob/"
    "8026cc50a0b2d08298d70d8ea141174f3545f087/downloads/"
)
REFERENCES = {
    "occ": {
        "file": "AES70-2-2024-AnnexA.xmi",
        "sha256": "d1063a30d4cc0f069772bf5f0fca5579bf9b6cd6b280e897e0ab260dadf634e8",
    },
    "ocp": {
        "file": "AES70-3-2024-AnnexA.xmi",
        "sha256": "dc99badd9df9967fa986f2c88c46135efbf5274c82303ee012eb0fb7b2240682",
    },
}

# The hand-written scalar and container codecs implement these OCP.1
# primitives. Identity types are represented separately in oca-types.
BASE_NAMES = """
OcaArray1D OcaBitSet16 OcaBitstring OcaBlob OcaBlobFixedLen OcaBoolean
OcaFloat32 OcaFloat64 OcaInt8 OcaInt16 OcaInt32 OcaInt64 OcaList OcaList32
OcaLongBlob OcaMap OcaMultiMap OcaString OcaUint8 OcaUint16 OcaUint32 OcaUint64
""".split()

# Resolve OCP.1 formats for aliases and legacy types with incomplete
# UML bindings. The published OCC's Deprecated Media Connector Datatypes
# specifies the UInt16 wire format for OcaMediaConnectorID.
WIRE_ALIASES = {
    "OcaIP4Address": "OcaString",
    "OcaIP4AddressAndPrefix": "OcaString",
    "OcaIP6Address": "OcaString",
    "OcaIP6AddressAndPrefix": "OcaString",
    "OcaJsonValue": "OcaString",
    "OcaMediaConnectorID": "OcaUint16",
    "OcaONoPath": "OcaList(OcaUint32)",
    "OcaOrganizationID": "OcaBlobFixedLen(3)",
}

ENUM_NAMES = """
OcaActionObjectSearchResultFlags OcaApplicationNetworkCommand
OcaApplicationNetworkState OcaBaseDataType OcaBlockConfigurability
OcaClassicalFilterShape OcaComponent OcaDelayUnit OcaDeviceGenericState
OcaDeviceState OcaDynamicsFunction OcaExecutableType OcaFilterPassband
OcaGenericEndState OcaGrouperMode OcaGrouperStatusChangeType OcaIODirection
OcaIP4AutoconfigMode OcaIP6AutoconfigMode OcaIntervalBounds OcaJobDisposition
OcaLevelDetectionLaw OcaLevelMeterLaw OcaLockState OcaMediaAccessMode
OcaMediaClockAvailability OcaMediaClockLockState OcaMediaClockType
OcaMediaConnectorCommand OcaMediaConnectorElement OcaMediaConnectorState
OcaMediaFrameFormat OcaMediaPlayOption OcaMediaRecorderPlayerState
OcaMediaStreamCastMode OcaMediaStreamEndpointCommand
OcaMediaStreamEndpointState OcaMediaStreamModeCapabilityDirection
OcaMediaTrackFunction OcaMediaTransportSessionState OcaMediaVolumePositionType
OcaMuteState OcaNetworkAdvertisingService OcaNetworkControlProtocol
OcaNetworkInterfaceCommand OcaNetworkInterfaceState OcaNetworkLinkType
OcaNetworkMediaProtocol OcaNetworkMediaSourceOrSink
OcaNetworkSignalChannelStatus OcaNetworkStatus OcaNotificationDeliveryMode
OcaObserverState OcaParameterMask OcaParametricEQShape OcaPolarityState
OcaPositionCoordinateSystem OcaPositionDescriptorFieldFlags OcaPowerState
OcaPowerSupplyLocation OcaPowerSupplyState OcaPowerSupplyType
OcaPresentationUnit OcaProgramRunMode OcaPropertyChangeType OcaRamperCommand
OcaRamperInterpolationLaw OcaRamperState OcaRelationalOperator OcaResetCause
OcaSamplingRateConverterType OcaSecurityType OcaSensorReadingState OcaStatus
OcaStreamConnectorStatus OcaStreamStatus OcaStreamType OcaStringComparisonType
OcaSubscriptionManagerState OcaSweepType OcaTaskCommand OcaTaskGenericState
OcaTaskManagerState OcaTaskSchedulerState OcaTaskState
OcaTimeDeliveryMechanism OcaTimeMode OcaTimeReferenceType
OcaTimeSourceAvailability OcaTimeSourceSyncStatus OcaUnitOfMeasure
OcaWaveformType
""".split()

STRUCT_NAMES = """
OcaActionObjectSearchResult OcaBlockMember OcaClassIdentification OcaCommand
OcaCommandResult OcaCommandSetResult OcaConstructionParameter OcaCounter
OcaCounterNotifierFilterParameters OcaCounterSet OcaCounterUpdate
OcaCounterUpdateEventData OcaDBr OcaDatasetSearchResult OcaDelayValue
OcaDeviceOperationalState OcaEvent OcaEventID OcaGlobalTypeIdentifier
OcaGroupException OcaGrouperCitizen OcaGrouperEnrollment OcaGrouperGroup
OcaGrouperStatusChangeEventData OcaIP4Gateway OcaIP4NetworkSettings
OcaIP6Gateway OcaIP6NetworkSettings OcaImpedance OcaLibVolData_ParamSet
OcaLibVolIdentifier OcaLibVolType OcaLibraryIdentifier OcaLogRecord
OcaManagerDescriptor OcaManufacturer OcaMatrixCommand OcaMatrixCoordinates
OcaMediaClockRate OcaMediaCoding OcaMediaConnection OcaMediaConnectorStatus
OcaMediaSinkConnector OcaMediaSinkConnectorChangedEventData
OcaMediaSourceConnector OcaMediaSourceConnectorChangedEventData
OcaMediaStreamEndpoint OcaMediaStreamEndpointStatus OcaMediaStreamMode
OcaMediaTransportSession OcaMediaTransportSessionConnection
OcaMediaTransportSessionConnectionState OcaMediaTransportSessionStatus
OcaMediaTransportTimingParameters OcaMediaVolumePosition OcaMethod OcaMethodID
OcaModelDescription OcaModelGUID OcaNetworkAdvertisingMechanism
OcaNetworkInterfaceAssignment OcaNetworkInterfaceStatus OcaNetworkStatistics
OcaNetworkSystemInterfaceID OcaOPath OcaObjectIdentification
OcaObjectListEventData OcaObservationEventData OcaObservationListEventData
OcaPort OcaPortClockMapEntry OcaPortID OcaPortIdentification
OcaPositionDescriptor OcaProduct OcaProgramResult OcaProperty
OcaPropertyDescriptor OcaPropertyID OcaProtoObjectIdentification OcaProtoPort
OcaProtoSignalPath OcaSignalPath OcaStream OcaStreamConnectorIdentification
OcaTask OcaTaskOperationalState OcaTaskStatus OcaTaskStatusChangedEventData
OcaTime OcaTimeDeliveryParameters_StreamEndpoint OcaTransferFunction
OcaTypedBlob OcaVersion OcaWhenPhysicalAbsolute OcaWhenPhysicalRelative
""".split()


def arguments(value: str) -> list[str]:
    parts = []
    level = 0
    start = 0
    for index, character in enumerate(value):
        if character == "<":
            level += 1
        elif character == ">":
            level -= 1
        elif character == "," and level == 0:
            parts.append(value[start:index].strip())
            start = index + 1
    return [*parts, value[start:].strip()]


class Annex:
    def __init__(self, path: Path, label: str):
        raw = path.read_bytes()
        if hashlib.sha256(raw).hexdigest() != REFERENCES[label]["sha256"]:
            raise ValueError(f"{path}: does not match the pinned {label} Annex")
        root = ET.fromstring(raw)
        model = root.find("uml:Model", NAMESPACES)
        if model is None:
            raise ValueError(f"{path}: missing UML model")
        self.label = label
        self.names = {
            element.attrib[XMI + "id"]: element.attrib["name"].strip()
            for element in root.iter("packagedElement")
            if XMI + "id" in element.attrib and "name" in element.attrib
        }
        self.bitsets = set()
        for element in root.findall(f"{XMI}Extension/elements/element"):
            properties = element.find("properties")
            if properties is not None and properties.get("stereotype") == "bitset":
                self.bitsets.add(element.attrib[XMI + "idref"])
        self.types = {}
        for element in model.iter("packagedElement"):
            name = element.get("name")
            kind = element.get(XMI + "type")
            if name and kind in ("uml:Class", "uml:Enumeration", "uml:DataType"):
                self.types.setdefault(name, element)

    def type_name(self, ref: str) -> str:
        # Enterprise Architect also encodes unresolved external name
        # references in the ID itself.
        if ref in self.names:
            return self.names[ref]
        return re.sub(r"^EA(?:none|Java)_", "", ref)

    def attributes(self, name: str) -> list[ET.Element]:
        # Select named fields and exclude association ends.
        return [
            field for field in self.types[name].findall("ownedAttribute")
            if field.get("name")
        ]

    def field_type(self, field: ET.Element) -> str:
        type_element = field.find("type")
        if type_element is None:
            raise ValueError(f"{field.attrib['name']}: missing type reference")
        return self.type_name(type_element.attrib[XMI + "idref"])

    def enum(self, name: str) -> dict:
        fields = self.attributes(name)
        field_types = {self.field_type(field) for field in fields}
        if field_types == {"OcaEnumItem"}:
            kind, wire_size = "enum", 1
        elif field_types == {"OcaEnumItem16"}:
            kind, wire_size = "enum", 2
        elif field_types == {name} and self.types[name].attrib[XMI + "id"] in self.bitsets:
            kind, wire_size = "bitset", 2
        else:
            raise ValueError(f"{name}: unsupported enum representation {field_types}")
        values = {}
        for field in fields:
            literal = field.find("defaultValue")
            if literal is None:
                raise ValueError(f"{name}.{field.attrib['name']}: missing assigned value")
            value = literal.attrib["value"].strip()
            base = 0 if value.casefold().startswith(("0x", "0b")) else 10
            values[field.attrib["name"].strip()] = int(value, base)
        result = {"source": self.label, "kind": kind, "wire_size": wire_size, "values": values}
        if name == "OcaNotificationDeliveryMode":
            # AES70-2018 spellings retained as Rust associated constants.
            values.update(Reliable=values["Normal"], Fast=values["Lightweight"])
            result["supplement"] = "notification_modes"
        if name == "OcaTimeDeliveryMechanism":
            # Use published assignments after the reserved value 10. The
            # Enterprise Architect export lacks the reserved slot here.
            values.update(
                AES11=11, TerrestrialRadio=12, GPS=13, Galileo=14, GLONASS=15,
                Beidou=16, INRSS=17,
            )
            result["supplement"] = "time_delivery"
        return result

    def wire_type(self, name: str) -> str:
        name = name.strip()
        generic = re.fullmatch(r"(\w+)\s*<(.*)>", name)
        if generic:
            args = [self.wire_type(part) for part in arguments(generic[2])]
            return f"{generic[1]}({', '.join(args)})"
        if name in WIRE_ALIASES:
            return WIRE_ALIASES[name]
        element = self.types.get(name)
        if element is not None and not self.attributes(name):
            base = element.find("generalization")
            if base is not None:
                parent = self.type_name(base.attrib["general"])
                return self.wire_type(parent)
        return name

    def struct(self, name: str) -> dict:
        fields = [
            {"name": field.attrib["name"], "type": self.wire_type(self.field_type(field))}
            for field in self.attributes(name)
            if field.get("isStatic") != "true"
        ]
        if not fields:
            raise ValueError(f"{name}: missing structure fields")
        result = {"source": self.label, "kind": "struct", "fields": fields}
        if any(self.field_type(field) == "OcaMediaConnectorID" for field in self.attributes(name)):
            result["supplement"] = "legacy_media_connector"
        return result


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    for label, reference in REFERENCES.items():
        parser.add_argument(f"--{label}", type=Path, default=ROOT / ".reference" / reference["file"])
    parser.add_argument("--output", type=Path, default=ROOT / "docs/spec/datatypes.json")
    args = parser.parse_args()
    occ = Annex(args.occ, "occ")
    ocp = Annex(args.ocp, "ocp")

    def annex_for(name: str) -> Annex:
        if name in occ.types:
            return occ
        if name in ocp.types:
            return ocp
        raise ValueError(f"{name}: not in the pinned Annexes")

    model = {
        "source": "AES70-2-2024 and AES70-3-2024, Annex A",
        "generated_by": "tools/extract_datatypes.py",
        "references": {
            **{
                label: {"url": TECHSITE + reference["file"], "sha256": reference["sha256"]}
                for label, reference in REFERENCES.items()
            },
            "legacy_media_connector": {
                "url": OCC_DOCS + "Deprecated%20Media%20Connector%20Datatypes.html#ocamediaconnectorid",
            },
            "notification_modes": {
                "url": OCC_DOCS + "Event%20%26%20Subscription%20Datatypes.html#ocanotificationdeliverymode",
            },
            "time_delivery": {
                "url": OCC_DOCS + "Time%20Source%20Datatypes.html#ocatimedeliverymechanism",
            },
        },
        "base_types": {name: {"source": "ocp"} for name in BASE_NAMES},
        "enums": {name: annex_for(name).enum(name) for name in ENUM_NAMES},
        "structs": {name: annex_for(name).struct(name) for name in STRUCT_NAMES},
    }
    args.output.write_text(json.dumps(model, indent=2) + "\n", encoding="utf-8")


if __name__ == "__main__":
    main()
