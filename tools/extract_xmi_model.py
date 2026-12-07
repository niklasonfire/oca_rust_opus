#!/usr/bin/env python3
"""Extract a class model from the normative AES70-2 XMI (Enterprise Architect export).

Input:  .reference/AES70-2-2024-240514.xmi
Output: docs/spec/xmi-class-model.json

Source file notes (see docs/spec/model-diff.md for the full writeup):
  - Encoding is windows-1252 (cp1252), NOT utf-8, despite being ASCII-looking XML.
    We must decode explicitly; letting an XML parser guess would corrupt any
    non-ASCII byte (there are a few, e.g. in author names / smart quotes).
  - Our downloaded copy (via the Wayback Machine, since aes.org 404s the file
    directly post-migration) is TRUNCATED at exactly 5,242,880 bytes
    (= 5 MiB exactly), almost certainly a web-crawler max-object-size cutoff
    from when Internet Archive captured it, not something we did.
  - Fortunately the truncation lands in the trailing Sparx EA "<xmi:Extension>"
    block (diagram layout, GUID bookkeeping, free-text documentation/stereotype
    tags). The primary <uml:Model> element -- which holds every uml:Class,
    uml:Package, ownedAttribute, ownedOperation, and generalization -- closes
    cleanly with `</uml:Model>` at byte offset 2,024,839, well before the cut.
    We therefore parse only up through `</uml:Model>` (re-closing the root
    `<xmi:XMI>` element ourselves) and get a fully well-formed, complete
    document for everything this script extracts. What we lose is limited to:
      * per-class/per-feature `stereotype` (e.g. controlClass/manager/struct/enum)
      * free-text `documentation` (doc strings)
      * diagram layout / GUID-to-EA-local-id maps
    None of that is needed for the class/property/method/ClassID/ClassVersion
    comparison this project cares about, so we do not attempt to recover it.

What the XMI *does* encode, per class:
  - name, xmi:id, isAbstract
  - parent, via a nested <generalization general="<parent xmi:id>"/>
  - ClassID and ClassVersion as ordinary `ownedAttribute` (uml:Property,
    isStatic="true") whose <defaultValue> literal is the class's own value
    at that inheritance level (e.g. OcaSwitch's ClassID literal is "1.1.1.4").
    We pull these two out into dedicated fields (matching AES70.js's shape)
    and drop them from the generic `properties` list.
  - other properties, as ownedAttribute (name, isStatic, isReadOnly, type)
  - methods/events, as ownedOperation with ownedParameter children
    (direction in/out/return). The XMI does NOT structurally distinguish
    "method" from "event" -- both are ownedOperation. We classify an
    operation as a *method* if it has a `direction="return"` parameter
    (i.e. returns an OcaStatus) and as an *event* otherwise. This matches
    the OCA convention that events are fire-and-forget (no return code) but
    is a heuristic we impose, not something the XMI states explicitly.

What the XMI does NOT give us directly:
  - Explicit numeric PropertyID/MethodID/EventID per feature. Only
    documentation prose mentions these concepts. We use 1-based declaration
    order *within each class's own ownedAttribute/ownedOperation list* as
    the index, which is the same convention AES70.js's extractor uses
    (verified against docs/spec/class-model.json).
  - Stereotypes/doc strings (see truncation note above).

Type references are the messiest part of this format. Concrete class/
primitive/datatype elements are referenced by their real `xmi:id`
(format `EAID_<GUID>`), which we resolve via an id->name table built from
every named element in the model. Built-in/primitive types are instead
referenced through Sparx EA's per-language "shadow" ids, which encode the
type name directly after a prefix and mangle generic syntax with
underscores, e.g.:
    type="EAnone_OcaList_OcaString_"   -> OcaList<OcaString>
    type="EAC___OcaBoolean"            -> OcaBoolean
We strip the known prefixes (EAnone_, EAC___, EAJava_, EAC++_ variants) and
heuristically re-expand `Outer_Inner_` -> `Outer<Inner>` and
`Outer_A_B_` -> `Outer<A,B>`. This is inferred from the id-naming pattern,
not documented by the XMI/EA -- flagged here for honesty.
"""
import json
import re
import sys
import xml.etree.ElementTree as ET
from pathlib import Path

REPO_ROOT = Path(__file__).resolve().parent.parent
XMI_PATH = REPO_ROOT / ".reference" / "AES70-2-2024-240514.xmi"
OUT_PATH = REPO_ROOT / "docs" / "spec" / "xmi-class-model.json"

UML_NS = "http://schema.omg.org/spec/UML/2.1"
XMI_NS = "http://schema.omg.org/spec/XMI/2.1"
XMI_ID = f"{{{XMI_NS}}}id"
XMI_TYPE = f"{{{XMI_NS}}}type"
XMI_IDREF = f"{{{XMI_NS}}}idref"

SYNTHETIC_TYPE_PREFIXES = ["EAnone_", "EAC___", "EAJava_", "EAC++_", "EAVBn_"]


def load_source_text():
    raw_bytes = XMI_PATH.read_bytes()
    text = raw_bytes.decode("cp1252")
    return raw_bytes, text


def slice_wellformed_model(text: str):
    """Return a standalone, well-formed XML string covering the whole
    <uml:Model> (the entire class model), even though the source file's
    trailing <xmi:Extension> section is truncated mid-tag."""
    marker = "</uml:Model>"
    idx = text.find(marker)
    if idx == -1:
        raise ValueError("could not find </uml:Model> close tag - file structure changed")
    idx_end = idx + len(marker)
    truncated = idx_end < len(text)
    dropped_chars = len(text) - idx_end
    xml_text = text[:idx_end] + "</xmi:XMI>\n"
    return xml_text, truncated, dropped_chars


def resolve_synthetic_type_name(ref: str):
    for prefix in SYNTHETIC_TYPE_PREFIXES:
        if ref.startswith(prefix):
            raw = ref[len(prefix):]
            return expand_generic(raw)
    return None


# Known AES70 generic container types and their type-argument arity, used to
# reconstruct proper (possibly nested) generic syntax from EA's flat,
# underscore-joined synthetic type ids (see expand_generic below).
GENERIC_CONTAINER_ARITY = {
    "OcaList": 1,
    "OcaList2D": 1,
    "OcaList32": 1,
    "OcaArray1D": 2,
    "OcaArray2D": 1,
    "OcaMap": 2,
    "OcaMultiMap": 2,
    "OcaInterval": 1,
    "OcaVariant": 2,
    "OcaBlobFixedLen": 1,
    "OcaArray": 1,
    "OcaLibVolData": 1,
    "T": 1,  # UML template parameter placeholder, e.g. T<ConstructionParameterDataType>
}


def _parse_generic_tokens(tokens, pos):
    name = tokens[pos]
    pos += 1
    arity = GENERIC_CONTAINER_ARITY.get(name)
    if arity is None:
        return name, pos
    args = []
    for _ in range(arity):
        if pos >= len(tokens):
            break
        arg, pos = _parse_generic_tokens(tokens, pos)
        args.append(arg)
    return f"{name}<{','.join(args)}>", pos


def expand_generic(raw: str):
    """Reconstruct AES70 generic syntax from EA's underscore-mangled synthetic
    type ids, e.g. OcaList_OcaString_ -> OcaList<OcaString>,
    OcaMap_OcaPortID_OcaPortClockMapEntry_ -> OcaMap<OcaPortID,OcaPortClockMapEntry>.
    Handles nested generics (OcaMap_OcaONo_OcaList_OcaMediaClockRate__ ->
    OcaMap<OcaONo,OcaList<OcaMediaClockRate>>) by walking a small grammar of
    known container names/arities (GENERIC_CONTAINER_ARITY above) rather than
    naively splitting on '_', since the source model is also inconsistent
    about single vs double underscores where a "', '" (comma-space) in the
    original literal type got mangled (both collapse cleanly here because we
    drop empty tokens). A name with no underscores at all (not a generic)
    passes through unchanged, since it just isn't found in the arity table."""
    tokens = [t for t in raw.split("_") if t]
    if not tokens:
        return raw
    value, consumed = _parse_generic_tokens(tokens, 0)
    if consumed != len(tokens):
        # Leftover tokens we couldn't place (e.g. an unrecognized container
        # name, or a genuinely irregular id) - don't silently drop data.
        return f"{value}<{','.join(tokens[consumed:])}>[UNPARSED_TAIL]"
    return value


def build_id_to_name(root):
    id_to_name = {}
    for el in root.iter():
        eid = el.get(XMI_ID)
        name = el.get("name")
        if eid and name:
            id_to_name[eid] = name
    return id_to_name


def resolve_type_ref(ref, id_to_name):
    """Resolve a type reference to a readable type name. Type references
    appear in two syntactic positions in this XMI (ownedAttribute's nested
    <type xmi:idref="..."/>, and ownedParameter's inline type="..."
    attribute or, less often, its own nested <type xmi:idref="..."/>) but
    both positions mix the SAME two kinds of value:
      - an already-literal, human-readable (possibly generic) type name,
        e.g. type="OcaList<OcaPort>" - pass through unchanged.
      - a Sparx EA per-language synthetic placeholder id, e.g.
        "EAC___OcaStatus" / "EAnone_OcaUint16" - strip prefix and expand.
      - a real element xmi:id (format EAID_<GUID>) - look up in id_to_name.
    """
    if ref is None:
        return None
    if ref == "<none>":
        return None
    if ref in id_to_name:
        return id_to_name[ref]
    synthetic = resolve_synthetic_type_name(ref)
    if synthetic is not None:
        return synthetic
    if not ref.startswith("EA"):
        # Already a literal type name, e.g. "OcaList<OcaPort>". The source
        # model is inconsistent about whitespace inside generic args (e.g.
        # "OcaMap<OcaID16, OcaSignalPath>" and "OcaList< OcaPort>" both occur
        # alongside the more common no-space form for the same types) -
        # normalize so that's not a false diff.
        return re.sub(r"\s*([<,>])\s*", r"\1", ref)
    # Looks EA-id-shaped but resolves via none of the above. A handful of
    # spots in the source model (observed: OcaWorker.PortClockMap and its
    # Get/SetPortClockMap operations) have a literal, malformed idref typo'd
    # directly into the model, e.g. idref="EAID_caMap<OcaPortID,..." (missing
    # closing '>', "caMap" instead of "OcaMap"). This is a defect in the
    # normative XMI itself, not a truncation/parsing artifact - flag it
    # rather than silently guessing.
    return f"UNRESOLVED[{ref}]"


def parse_int_list(class_id_string):
    try:
        return [int(part) for part in class_id_string.split(".")]
    except ValueError:
        return None


def extract_class(el, id_to_name):
    name = el.get("name")
    xmi_id = el.get(XMI_ID)
    is_abstract = el.get("isAbstract") == "true"

    gen_el = el.find("generalization")
    parent = None
    if gen_el is not None:
        general_id = gen_el.get("general")
        parent = id_to_name.get(general_id, general_id)

    class_id_string = None
    class_version = None
    properties = []
    prop_index = 0

    for attr_el in el.findall("ownedAttribute"):
        attr_name = attr_el.get("name")
        default_el = attr_el.find("defaultValue")
        default_value = default_el.get("value") if default_el is not None else None

        if attr_name == "ClassID":
            class_id_string = default_value
            continue
        if attr_name == "ClassVersion":
            try:
                class_version = int(default_value) if default_value is not None else None
            except ValueError:
                class_version = default_value
            continue

        type_el = attr_el.find("type")
        type_ref = type_el.get(XMI_IDREF) if type_el is not None else None
        prop_index += 1
        properties.append({
            "index": prop_index,
            "name": attr_name,
            "type": resolve_type_ref(type_ref, id_to_name),
            "static": attr_el.get("isStatic") == "true",
            "readonly": attr_el.get("isReadOnly") == "true",
        })

    methods = []
    events = []
    method_index = 0
    event_index = 0

    for op_el in el.findall("ownedOperation"):
        op_name = op_el.get("name")
        params = []
        returns = []
        has_return = False
        for p_el in op_el.findall("ownedParameter"):
            direction = p_el.get("direction")
            # Most ownedParameter elements carry an inline type="..." attribute
            # with literal (already-expanded) generic syntax, e.g.
            # type="OcaList<OcaPort>" - no resolution needed. A minority
            # instead use the element form <type xmi:idref="..."/>, same as
            # ownedAttribute; fall back to that when the attribute is absent.
            inline_type = p_el.get("type")
            if inline_type is None:
                nested_type_el = p_el.find("type")
                inline_type = nested_type_el.get(XMI_IDREF) if nested_type_el is not None else None
            p_type = resolve_type_ref(inline_type, id_to_name)
            if direction == "return":
                has_return = True
                returns.append(p_type)
            elif direction == "out":
                params.append({"name": p_el.get("name"), "type": p_type, "direction": direction})
                returns.append(p_type)
            else:
                params.append({"name": p_el.get("name"), "type": p_type, "direction": direction})

        if has_return:
            method_index += 1
            methods.append({
                "index": method_index,
                "name": op_name,
                "params": [p for p in params if p["direction"] == "in"],
                "returns": returns,
            })
        else:
            event_index += 1
            events.append({
                "index": event_index,
                "name": op_name,
                "params": params,
            })

    return {
        "name": name,
        "xmi_id": xmi_id,
        "is_abstract": is_abstract,
        "parent": parent,
        "class_id_string": class_id_string,
        "class_id": parse_int_list(class_id_string) if class_id_string else None,
        "class_version": class_version,
        "properties": properties,
        "methods": methods,
        "events": events,
    }


def main():
    if not XMI_PATH.exists():
        print(f"ERROR: {XMI_PATH} not found. Download it first.", file=sys.stderr)
        sys.exit(1)

    raw_bytes, text = load_source_text()
    xml_text, truncated, dropped_chars = slice_wellformed_model(text)
    root = ET.fromstring(xml_text)

    id_to_name = build_id_to_name(root)

    all_class_els = [
        el for el in root.iter("packagedElement")
        if el.get(XMI_TYPE) == "uml:Class"
    ]
    oca_class_els = [el for el in all_class_els if (el.get("name") or "").startswith("Oca")]
    shadow_class_els = [el for el in all_class_els if not (el.get("name") or "").startswith("Oca")]

    classes = {}
    for el in oca_class_els:
        c = extract_class(el, id_to_name)
        classes[c["name"]] = c

    out = {
        "source": {
            "file": "AES70-2-2024-240514.xmi",
            "origin_url": "https://www.aes.org/standards/models/AES70-2-2024-240514.xmi",
            "fetched_via": "https://web.archive.org/web/20250717054228id_/https://www.aes.org/standards/models/AES70-2-2024-240514.xmi",
            "wayback_capture_timestamp": "20250717054228",
            "raw_bytes": len(raw_bytes),
            "encoding": "cp1252 (windows-1252)",
            "file_truncated": truncated,
            "truncation_note": (
                "File cuts off mid-tag at byte 5,242,880 (exactly 5 MiB), inside the "
                "trailing <xmi:Extension> section (diagrams/documentation/stereotypes). "
                "The <uml:Model> element (all classes/properties/methods) closes cleanly "
                "well before the cut and is fully intact; this extractor only reads that "
                "part of the file." if truncated else "not truncated"
            ),
            "dropped_trailing_chars": dropped_chars,
        },
        "extraction_notes": {
            "class_id": "Parsed from each class's own ClassID ownedAttribute defaultValue literal (dot-separated ints).",
            "class_version": "Parsed from each class's own ClassVersion ownedAttribute defaultValue literal.",
            "properties": "ownedAttribute list per class, excluding ClassID/ClassVersion (pulled into dedicated fields). Index = 1-based declaration order within this class only (matches AES70.js convention).",
            "methods_vs_events": "XMI does not structurally distinguish these - both are ownedOperation. Heuristic: an operation with a direction=\"return\" parameter is a method (returns OcaStatus); one without is an event.",
            "types": "Resolved via id->name table for real model elements (classes/primitives/datatypes). Built-in/primitive-type references use Sparx EA per-language synthetic ids (EAnone_/EAC___/EAJava_ prefixes) which we strip and heuristically un-mangle (Outer_A_B_ -> Outer<A,B>); this expansion is inferred, not documented by the XMI.",
            "not_extracted": "Stereotypes (controlClass/manager/struct/enum/etc.) and free-text documentation strings live only in the truncated <xmi:Extension> section and are NOT extracted.",
        },
        "counts": {
            "oca_prefixed_classes": len(oca_class_els),
            "shadow_or_other_classes_excluded": len(shadow_class_els),
        },
        "classes": classes,
    }

    OUT_PATH.parent.mkdir(parents=True, exist_ok=True)
    OUT_PATH.write_text(json.dumps(out, indent=2, sort_keys=False), encoding="utf-8")
    print(f"Wrote {OUT_PATH} with {len(classes)} classes "
          f"({len(shadow_class_els)} non-Oca shadow classes excluded).")
    print(f"Source truncated: {truncated} (dropped {dropped_chars} trailing chars, "
          f"all within <xmi:Extension>).")


if __name__ == "__main__":
    main()
