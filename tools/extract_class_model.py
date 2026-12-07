#!/usr/bin/env python3
"""Select the Stack's wire interface facts from AES70-2-2024 Annex A.

Pass a local copy of the pinned XMI. Only member identities, wire numbers and
signatures are written. The XMI itself, its layout and descriptive text stay
outside version control.
"""

from __future__ import annotations

import argparse
from collections import defaultdict
from dataclasses import dataclass
import hashlib
import json
from pathlib import Path
import re
from xml.etree import ElementTree

ROOT = Path(__file__).resolve().parent.parent
OUTPUT = ROOT / "docs/spec/class-model.json"
ANNEX_SHA256 = "d1063a30d4cc0f069772bf5f0fca5579bf9b6cd6b280e897e0ab260dadf634e8"
ANNEX_URL = (
    "https://github.com/OCAAlliance/ocaalliance.github.io/blob/"
    "8026cc50a0b2d08298d70d8ea141174f3545f087/downloads/AES70-2-2024-AnnexA.xmi"
)
XMI = "{http://schema.omg.org/spec/XMI/2.1}"

# The existing registry covers the 119 class names documented in the published
# AES70-OCC control-class guide. These four Annex classes are outside that API.
OUTSIDE_STACK_REGISTRY = frozenset({
    "OcaBlockFactory", "OcaCounterSetAgent", "OcaEventHandler", "OcaLibrary",
})

# Semantic aliases and the single-field temperature encoding used by the
# Stack's Rust storage. These are wire representations, not alternate field
# names. See Annex A's Data Types/generalizations and OcaTemperature.
WIRE_SCALAR = {
    "OcaONo": "OcaUint32",
    "OcaProtoONo": "OcaUint32",
    "OcaLibVolID": "OcaUint32",
    "OcaID16": "OcaUint16",
    "OcaMimeType": "OcaString",
    "OcaNetworkAddress": "OcaBlob",
    "OcaRolePath": "OcaList<OcaString>",
    "OcaONoPath": "OcaList<OcaUint32>",
    "OcaJsonValue": "OcaString",
    "OcaTimeInterval": "OcaFloat32",
    "OcaDB": "OcaFloat32",
    "OcaDBz": "OcaFloat32",
    "OcaFrequency": "OcaFloat32",
    "OcaTemperature": "OcaFloat32",
}
# Legacy method names still exposed by the Stack's lookup API. These
# mappings come from matching method IDs in the MIT-licensed AES70py 1.0.2
# control classes (b034324860175d2ba8c547ef5713b6a6daa96e84). The current
# protocol names and signatures come from the Annex.
LEGACY_METHOD_NAMES = {
    ("OcaBitstringActuator", 4): "GetBitstring",
    ("OcaBitstringActuator", 5): "SetBitstring",
    ("OcaBitstringSensor", 3): "GetBitString",
    # Stack convenience names from the MIT donor's legacy Q property alias.
    ("OcaFilterParametric", 5): "GetQ",
    ("OcaFilterParametric", 6): "SetQ",
    ("OcaMediaClock", 6): "GetCurrentRate",
    ("OcaMediaClock", 7): "SetCurrentRate",
    ("OcaStringSensor", 1): "GetString",
}
AES70PY_CONTROLLER = (
    "https://github.com/AES70py/aes70py/tree/"
    "b034324860175d2ba8c547ef5713b6a6daa96e84/src/aes70/controller/control_classes"
)

# The published 2024 class description specifies a single structured input
# for 4.2. The EA export lists that input's three wire arrays individually.
# https://docs.deuso.de/AES70-OCC/Control%20Classes/OcaFilterArbitraryCurve.html
GROUPED_METHOD_INPUT = {("OcaFilterArbitraryCurve", 2): ["OcaTransferFunction"]}

# Explicit relationships where a method name does not match the property
# suffix. The Annex and its published OCC rendering describe each relation.
ACCESSOR_SUFFIX = {
    ("OcaControlNetwork", "Protocol"): "ControlProtocol",
    ("OcaFilterPolynomial", "A"): "Coefficients",
    ("OcaFilterPolynomial", "B"): "Coefficients",
    ("OcaMediaClock", "CurrentRate"): "Rate",
    ("OcaMediaClock", "RatesSupported"): "SupportedRates",
}

TYPE_NAMES = re.compile(r"[A-Za-z_]\w*")
COORDINATE = re.compile(r"(\d+)([mpe])(\d+)(?:\s+(.*))?")
SYMBOL_ID = XMI + "id"
SYMBOL_REF = XMI + "idref"


@dataclass(frozen=True)
class Member:
    name: str
    level: int
    index: int
    deprecated: bool
    element: ElementTree.Element
    extension: ElementTree.Element


def required(element: ElementTree.Element, path: str) -> ElementTree.Element:
    child = element.find(path)
    if child is None:
        raise ValueError(f"{element.tag} is missing {path}")
    return child


def static_value(element: ElementTree.Element, name: str) -> str | None:
    attribute = element.find(f"ownedAttribute[@name='{name}']")
    if attribute is None or attribute.get("isStatic") != "true":
        return None
    default = attribute.find("defaultValue")
    return default.get("value") if default is not None else None


def normalize_type(name: str) -> str:
    name = re.sub(r"\s+", "", name)
    return TYPE_NAMES.sub(lambda part: WIRE_SCALAR.get(part[0], part[0]), name)


def resolve_type(
    element: ElementTree.Element,
    symbols: dict[str, ElementTree.Element],
    extension: ElementTree.Element | None,
) -> str:
    type_ref = element.get("type")
    if type_ref is None:
        type_ref = required(element, "type").attrib[SYMBOL_REF]
    if type_ref in symbols:
        return normalize_type(symbols[type_ref].attrib["name"])
    # The export leaves some template type references unresolved in the UML
    # tree. The extension records the decoded type at the same member's ID.
    if extension is None:
        raise ValueError(f"{element.get('name')}: unresolved type {type_ref}")
    return normalize_type(required(extension, "properties").attrib["type"])


def own_members(
    extension: ElementTree.Element,
    symbols: dict[str, ElementTree.Element],
    level: int,
) -> dict[str, dict[int, list[Member]]]:
    groups: dict[str, dict[int, list[Member]]] = {
        "m": defaultdict(list), "p": defaultdict(list), "e": defaultdict(list),
    }
    for path in ("attributes/attribute", "operations/operation"):
        for member in extension.findall(path):
            style = member.find("style")
            tag = style.get("value", "").strip() if style is not None else ""
            if not tag:
                # UML-only associations do not occupy a wire position.
                continue
            coordinate = COORDINATE.fullmatch(tag)
            if coordinate is None:
                raise ValueError(f"{extension.get('name')}.{member.get('name')}: {tag}")
            def_level, kind, index, revisions = coordinate.groups()
            if int(def_level) != level:
                # ClassID and ClassVersion override OcaRoot properties.
                if (kind == "p" and int(def_level) == 1
                        and member.get("name") in {"ClassID", "ClassVersion"}):
                    continue
                raise ValueError(f"{extension.get('name')}.{member.get('name')}: {coordinate[0]}")
            groups[kind][int(index)].append(Member(
                name=member.attrib["name"],
                level=level,
                index=int(index),
                deprecated=bool(revisions and any(
                    token.startswith("d:") for token in revisions.split()
                )),
                element=symbols[member.attrib[SYMBOL_REF]],
                extension=member,
            ))
    return groups


def choose_member(candidates: list[Member]) -> Member:
    current = [candidate for candidate in candidates if not candidate.deprecated]
    if len(current) == 1:
        return current[0]
    if not current and len(candidates) == 1:
        # Keep a historical position on the wire when it has not been reused.
        return candidates[0]
    raise ValueError(f"ambiguous member at {candidates[0].level}.{candidates[0].index}: "
                     + ", ".join(candidate.name for candidate in candidates))


def parameters(
    member: Member, symbols: dict[str, ElementTree.Element], direction: str
) -> list[str]:
    translations = {p.attrib[SYMBOL_REF]: p for p in member.extension.findall("parameters/parameter")}
    return [
        resolve_type(parameter, symbols, translations.get(parameter.attrib[SYMBOL_ID]))
        for parameter in member.element.findall("ownedParameter")
        if parameter.get("direction", "in") in {direction, "inout"}
    ]


def method_record(
    class_name: str, candidates: list[Member], symbols: dict[str, ElementTree.Element]
) -> dict:
    member = choose_member(candidates)
    inputs = GROUPED_METHOD_INPUT.get((class_name, member.index))
    record = {
        "name": member.name,
        "def_level": member.level,
        "index": member.index,
        "params": inputs if inputs is not None else parameters(member, symbols, "in"),
        "returns": parameters(member, symbols, "out"),
    }
    # An alias names a wire coordinate, not a second signature. Senders
    # still select the parameters for the class version they communicate with.
    aliases = {other.name for other in candidates if other != member}
    legacy = LEGACY_METHOD_NAMES.get((class_name, member.index))
    if legacy is not None and legacy != member.name:
        aliases.add(legacy)
    if aliases:
        record["aliases"] = sorted(aliases)
    return record


def property_record(
    class_name: str,
    candidates: list[Member],
    methods: dict[str, dict],
    symbols: dict[str, ElementTree.Element],
) -> dict:
    member = choose_member(candidates)
    type_name = resolve_type(member.element, symbols, member.extension)
    suffix = ACCESSOR_SUFFIX.get((class_name, member.name), member.name)
    suffixes = [suffix, *(other.name for other in candidates if other != member)]

    def accessor(prefix: str) -> str | None:
        for name in suffixes:
            method = methods.get((prefix + name).casefold())
            if method is not None:
                return method["name"]
        return None

    return {
        "name": member.name,
        "type": type_name,
        "def_level": member.level,
        "index": member.index,
        "readonly": member.element.get("isReadOnly") == "true",
        "getter": accessor("Get"),
        "setter": accessor("Set"),
    }


def class_record(
    element: ElementTree.Element,
    extension: ElementTree.Element,
    symbols: dict[str, ElementTree.Element],
) -> dict:
    class_id_string = static_value(element, "ClassID")
    version = static_value(element, "ClassVersion")
    if class_id_string is None or version is None:
        raise ValueError(f"{element.get('name')}: missing wire class identity")
    class_id = [int(component) for component in class_id_string.split(".")]
    level = len(class_id)
    members = own_members(extension, symbols, level)
    class_name = element.attrib["name"]
    methods = [method_record(class_name, candidates, symbols)
               for _, candidates in sorted(members["m"].items())]
    by_name = {
        name.casefold(): method
        for method in methods
        for name in [method["name"], *method.get("aliases", [])]
    }
    props = [property_record(class_name, candidates, by_name, symbols)
             for _, candidates in sorted(members["p"].items())]
    events = []
    for index, candidates in sorted(members["e"].items()):
        event = choose_member(candidates)
        events.append({"name": event.name, "def_level": level, "index": index,
                       "params": parameters(event, symbols, "in")})
    generalization = element.find("generalization")
    parent = symbols[generalization.attrib["general"]].get("name") if generalization is not None else None
    return {
        "name": class_name,
        "class_id": class_id,
        "class_id_string": class_id_string,
        "class_version": int(version),
        "def_level": level,
        "parent": parent,
        "methods": methods,
        "properties": props,
        "events": events,
    }


def extract(path: Path) -> dict:
    source = path.read_bytes()
    if hashlib.sha256(source).hexdigest() != ANNEX_SHA256:
        raise ValueError("unexpected AES70-2 Annex A hash; use the pinned revision in the source notes")
    model = ElementTree.fromstring(source)
    symbols = {element.attrib[SYMBOL_ID]: element
               for element in model.iter() if SYMBOL_ID in element.attrib}
    extensions = {element.attrib[SYMBOL_REF]: element for element in
                  required(model, f"{XMI}Extension/elements").findall("element")}
    classes = {
        element.attrib["name"]: class_record(element, extensions[symbol_id], symbols)
        for symbol_id, element in symbols.items()
        if element.tag == "packagedElement"
        and element.get(XMI + "type") == "uml:Class"
        and "name" in element.attrib
        and element.attrib["name"] not in OUTSIDE_STACK_REGISTRY
        and static_value(element, "ClassID") is not None
        and static_value(element, "ClassVersion") is not None
    }
    for name, cls in classes.items():
        parent = cls["parent"]
        if parent is None and name == "OcaRoot":
            continue
        if parent not in classes or cls["class_id"][:-1] != classes[parent]["class_id"]:
            raise ValueError(f"{name}: class ID {cls['class_id_string']} does not extend {parent}")
    return {
        "source": "AES70-2-2024 Annex A (selected OCP.1 interface facts)",
        "source_url": ANNEX_URL,
        "source_sha256": ANNEX_SHA256,
        "legacy_method_names_source": AES70PY_CONTROLLER,
        "classes": dict(sorted(classes.items())),
    }


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("annex", type=Path, help="local file from the pinned AES70-2 Annex A revision")
    parser.add_argument("--output", type=Path, default=OUTPUT)
    args = parser.parse_args()
    args.output.write_text(json.dumps(extract(args.annex), indent=2) + "\n", encoding="utf-8")


if __name__ == "__main__":
    main()
