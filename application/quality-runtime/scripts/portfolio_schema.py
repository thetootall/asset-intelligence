"""Declarative workbook mappings. No expressions, code, file paths or network reads."""
import hashlib
import json
import re
from pathlib import Path

DEFAULT = Path(__file__).with_name('portfolio-input-schema.json')


def label(value):
    return re.sub(r'\s+', ' ', str(value or '').replace('\u00a0', ' ')).strip().casefold()


def canonical(value):
    return json.dumps(value, ensure_ascii=False, sort_keys=True, separators=(',', ':'), allow_nan=False).encode('utf-8')


def validate(schema, contracts):
    def keys(value, allowed):
        if not isinstance(value, dict) or set(value)-set(allowed):
            raise ValueError('Schema contains an unsupported property or object.')

    def aliases(values):
        if (not isinstance(values, list) or not 1 <= len(values) <= 30
                or any(not isinstance(v, str) or not label(v) or len(v) > 256 for v in values)
                or len({label(v) for v in values}) != len(values)):
            raise ValueError('Header aliases must be unique, nonempty text values (maximum 30 per field).')

    def column(value):
        if type(value) is not int or not 1 <= value <= 16384:
            raise ValueError('Schema column numbers must be integers between 1 and 16384.')

    keys(schema, ['SchemaVersion','Id','Version','HeaderSearchRows','IdentityFields','Fields','Layouts'])
    if schema.get('SchemaVersion') != '1.0' or len(canonical(schema)) > 200000:
        raise ValueError('Unsupported input schema format or schema exceeds 200 KB.')
    for key in ['Id','Version']:
        if not isinstance(schema.get(key), str) or not re.fullmatch(r'[A-Za-z0-9_.-]{1,80}', schema[key]):
            raise ValueError(f'Schema {key} must be a short alphanumeric identifier.')
    if type(schema.get('HeaderSearchRows')) is not int or not 1 <= schema['HeaderSearchRows'] <= 20:
        raise ValueError('HeaderSearchRows must be between 1 and 20.')
    if schema.get('IdentityFields') != ['VendorName','BusinessUnit']:
        raise ValueError('Portfolio identity requires VendorName and BusinessUnit.')
    fields = schema.get('Fields')
    if not isinstance(fields, dict) or fields.keys() != contracts.keys():
        raise ValueError('Input schema must define every supported portfolio field, without unknown output fields.')
    for field, definition in fields.items():
        keys(definition, ['Type','Normalizer','Required','Aliases'])
        if (definition.get('Type'), definition.get('Normalizer')) != contracts[field]:
            raise ValueError(f'{field}: type and normalizer must match the portfolio output contract {contracts[field]}.')
        if type(definition.get('Required')) is not bool:
            raise ValueError(f'{field}: Required must be true or false.')
        if field in schema['IdentityFields'] and not definition['Required']:
            raise ValueError('Identity fields cannot be optional.')
        aliases(definition.get('Aliases'))
    layouts = schema.get('Layouts')
    if not isinstance(layouts, list) or not 1 <= len(layouts) <= 10:
        raise ValueError('Define between 1 and 10 workbook layouts.')
    ids = set()
    for layout in layouts:
        keys(layout, ['Id','Sections','Anchors','Mappings','OrderedFields'])
        if not isinstance(layout.get('Id'), str) or not re.fullmatch(r'[A-Za-z0-9_.-]{1,80}', layout['Id']) or layout['Id'] in ids:
            raise ValueError('Layout IDs must be unique short identifiers.')
        ids.add(layout['Id'])
        sections = layout.get('Sections')
        if not isinstance(sections, dict) or len(sections) > 20:
            raise ValueError('Sections must name bounded column ranges.')
        for name, bounds in sections.items():
            if not re.fullmatch(r'[A-Za-z0-9_.-]{1,80}', name) or not isinstance(bounds, list) or len(bounds) != 2:
                raise ValueError('Sections require a name and [first, last] column numbers.')
            for c in bounds: column(c)
            if bounds[0] > bounds[1]: raise ValueError('Section start must precede its end.')
        anchors = layout.get('Anchors')
        if not isinstance(anchors, list) or not 1 <= len(anchors) <= 100:
            raise ValueError('Each layout requires bounded header anchors.')
        used = set()
        for anchor in anchors:
            keys(anchor, ['Column','Aliases']); column(anchor.get('Column')); aliases(anchor.get('Aliases'))
            if anchor['Column'] in used: raise ValueError('Duplicate layout anchor column.')
            used.add(anchor['Column'])
        mappings = layout.get('Mappings')
        if not isinstance(mappings, dict) or set(mappings)-set(fields):
            raise ValueError('Layout mappings must use supported field names.')
        for field, mapping in mappings.items():
            keys(mapping, ['Section','Column','Aliases','Absent'])
            if 'Absent' in mapping:
                if mapping != {'Absent':True} or field in schema['IdentityFields']:
                    raise ValueError('Absent fields cannot be identities or contain another mapping.')
                continue
            if 'Section' in mapping and (not isinstance(mapping['Section'], str) or mapping['Section'] not in sections): raise ValueError('Unknown mapping section.')
            if 'Column' in mapping:
                column(mapping['Column'])
                if 'Section' in mapping:
                    lo, hi = sections[mapping['Section']]
                    if not lo <= mapping['Column'] <= hi: raise ValueError('Mapped column is outside its section.')
            if 'Aliases' in mapping: aliases(mapping['Aliases'])
        orders = layout.get('OrderedFields')
        if not isinstance(orders, list) or len(orders) > 20:
            raise ValueError('OrderedFields must be a list of field sequences.')
        for order in orders:
            if not isinstance(order, list) or len(order) < 2 or any(not isinstance(f, str) for f in order) or len(set(order)) != len(order) or any(f not in fields for f in order):
                raise ValueError('Field order constraints must name unique supported fields.')
    return schema


def load(contracts, path=None):
    value = json.loads((Path(path) if path else DEFAULT).read_text(encoding='utf-8-sig'))
    validate(value, contracts)
    return value


def metadata(schema, settings_version=None):
    return dict(Id=schema['Id'], Version=schema['Version'], Sha256=hashlib.sha256(canonical(schema)).hexdigest(),
                SettingsVersion=settings_version, File='input-schema.json')


def find_header(rows, schema):
    matches = []
    for r in range(1, schema['HeaderSearchRows']+1):
        labels = [label(c.get('value')) for c in rows.get(r, {}).values()]
        if all(any(v in {label(a) for a in schema['Fields'][f]['Aliases']} for v in labels) for f in schema['IdentityFields']):
            matches.append(r)
    if len(matches) != 1:
        raise ValueError('Cannot uniquely locate identity headings within the configured header search rows.')
    return matches[0]


def resolve(rows, schema):
    start = find_header(rows, schema)
    headings = {c:label(v.get('value')) for c,v in rows[start].items() if label(v.get('value'))}
    candidates, failures = [], []
    for layout in schema['Layouts']:
        mismatches = [f"column {a['Column']}: expected {' / '.join(a['Aliases'])}, found {headings.get(a['Column'])!r}"
                      for a in layout['Anchors'] if headings.get(a['Column']) not in {label(v) for v in a['Aliases']}]
        if not mismatches: candidates.append(layout)
        failures.append((len(mismatches),layout['Id'],mismatches))
    if not candidates:
        _, name, reasons = min(failures)
        raise ValueError(f'No schema layout matches. Closest layout {name}: ' + '; '.join(reasons))
    if len(candidates) != 1:
        raise ValueError('Multiple schema layouts match; make their anchors unambiguous.')
    layout = candidates[0]; mapping = {}; known = set()
    for field, definition in schema['Fields'].items():
        config = layout['Mappings'].get(field,{})
        if config.get('Absent'): continue
        accepted = {label(a) for a in config.get('Aliases',definition['Aliases'])}
        known.update(accepted)
        cols = [c for c,h in headings.items() if h in accepted]
        if 'Section' in config:
            lo,hi = layout['Sections'][config['Section']]; cols = [c for c in cols if lo <= c <= hi]
        if 'Column' in config: cols = [c for c in cols if c == config['Column']]
        if len(cols) > 1: raise ValueError(f'Ambiguous header for {field}: columns {cols}. Update its schema section or column mapping.')
        if not cols and definition['Required']: raise ValueError(f'Missing required heading for {field} in layout {layout["Id"]}.')
        if cols:
            if cols[0] in mapping.values(): raise ValueError(f'Column {cols[0]} maps to more than one output field.')
            mapping[field] = cols[0]
    unused = [c for c,h in headings.items() if h in known and c not in mapping.values()]
    if unused: raise ValueError(f'Known headers outside their schema mappings: columns {unused}. No duplicate values are discarded.')
    for order in layout['OrderedFields']:
        cols = [mapping.get(f) for f in order]
        if any(c is None for c in cols) or cols != sorted(set(cols)):
            raise ValueError(f'Commercial field order is invalid in layout {layout["Id"]}: {order}.')
    return start,mapping,headings,layout['Id']
