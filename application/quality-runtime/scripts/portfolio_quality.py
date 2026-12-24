"""Read-only XLSX preflight. No network calls, workbook writes, or database access."""
from __future__ import annotations

import argparse
from collections import Counter, defaultdict
from copy import deepcopy
from datetime import date, datetime, timedelta, timezone
from decimal import Decimal, InvalidOperation
import hashlib
import html
import json
from pathlib import Path
import re
import subprocess
import sys
import zipfile
import xml.etree.ElementTree as ET
import portfolio_schema

ROOT = Path(__file__).resolve().parents[1]
RULES_PATH = Path(__file__).with_name('portfolio-quality-rules.json')
NS = {'s': 'http://schemas.openxmlformats.org/spreadsheetml/2006/main'}
REL = '{http://schemas.openxmlformats.org/officeDocument/2006/relationships}id'
FIELDS = {1:'VendorName',2:'BusinessUnit',3:'BusinessOwner',4:'Admin',5:'OverallStatus',
 7:'BaselineRenewalDate',8:'BaselineAnnualCost',9:'BaselineCurrency',10:'BaselineContractType',11:'BaselineTerms',
 13:'ConsolidationProbability',14:'ConsolidationRationale',15:'ConsolidationNotes',17:'ReviewStatus',18:'StatusNotes',
 19:'LastUpdatedDate',20:'CurrentAnnualCost',21:'CurrentCurrency',22:'CurrentContractType',23:'CurrentTerms',
 24:'CurrentRenewalDate',25:'DecisionDetails',26:'DecisionOwner',27:'DecisionDate',29:'Category',30:'Subcategory',
 31:'UsageDescription',32:'SecurityVendorReview',33:'Executive',34:'RenewalMaterial',35:'Reseller',
 36:'RequesterForReq',37:'RequestNumber',38:'CostCenter',39:'JanJul26CostCenterSpend',40:'SeatCount',
 41:'FY27SoftwareContractAmount',42:'FY27UsageContractAmount',43:'PurchaseOrderNumber'}
DATE_FIELDS = {'BaselineRenewalDate','CurrentRenewalDate','DecisionDate','LastUpdatedDate'}
NUMBER_FIELDS = {'BaselineAnnualCost','CurrentAnnualCost','JanJul26CostCenterSpend','SeatCount','FY27SoftwareContractAmount','FY27UsageContractAmount'}
PEOPLE_FIELDS = {'BusinessOwner','Admin','Executive','DecisionOwner','RequesterForReq'}
EXTRA_FIELDS = ('ContractStartDate', 'ContractEndDate', 'FinalSpend', 'AutoRenew', 'VendorStatus', 'SourcingOwner', 'BaselinePurchaseOrderNumber', 'SimilarTools', 'BudgetImpact', 'ReviewCostCenter', 'VendorCategory', 'BaselineWssContractId', 'ReviewWssContractId', 'ReviewContractStartDate', 'ReviewContractEndDate', 'ReviewFinalSpend', 'ReviewPurchaseOrderNumber', 'FinancialImpact')
EXTRA_DATES = {'ContractStartDate','ContractEndDate','ReviewContractStartDate','ReviewContractEndDate'}
EXTRA_NUMBERS = {'FinalSpend','ReviewFinalSpend'}
NULLS = {'', 'n/a', 'na', 'unknown', 'null', 'none', '(none)', 'tbd', 'tbc', '-', '—'}
MONTH_NAMES = ['january', 'february', 'march', 'april', 'may', 'june',
               'july', 'august', 'september', 'october', 'november', 'december']
MONTHS = {name: number for number, name in enumerate(MONTH_NAMES, 1)}
MONTHS.update({name[:3]: number for number, name in enumerate(MONTH_NAMES, 1)})
MONTHS['sept'] = 9
SUPPORTED_CURRENCIES = {'USD','EUR','GBP','AUD','CAD','CHF','SEK','NOK','DKK','NZD','SGD','HKD',
                        'JPY','INR','PHP','ZAR','BRL','PLN','CZK','ILS','AED','CNY','MXN'}
CURRENCY_ALIASES = {
    'us dollar':'USD', 'us dollars':'USD', 'u.s. dollar':'USD', 'u.s. dollars':'USD',
    'united states dollar':'USD', 'united states dollars':'USD', 'us$':'USD',
    'euro':'EUR', 'euros':'EUR', '€':'EUR',
    'british pound':'GBP', 'british pounds':'GBP', 'pound sterling':'GBP', '£':'GBP',
    'canadian dollar':'CAD', 'canadian dollars':'CAD', 'ca$':'CAD',
    'australian dollar':'AUD', 'australian dollars':'AUD', 'au$':'AUD',
    'new zealand dollar':'NZD', 'new zealand dollars':'NZD', 'nz$':'NZD',
    'singapore dollar':'SGD', 'singapore dollars':'SGD', 'sg$':'SGD',
    'hong kong dollar':'HKD', 'hong kong dollars':'HKD', 'hk$':'HKD',
    'swiss franc':'CHF', 'swiss francs':'CHF', 'swedish krona':'SEK',
    'norwegian krone':'NOK', 'danish krone':'DKK', 'japanese yen':'JPY',
    'indian rupee':'INR', 'indian rupees':'INR', 'philippine peso':'PHP',
    'south african rand':'ZAR', 'brazilian real':'BRL', 'polish zloty':'PLN',
    'czech koruna':'CZK', 'israeli new shekel':'ILS', 'uae dirham':'AED',
    'chinese yuan':'CNY', 'mexican peso':'MXN'
}


def sha(path):
    return hashlib.sha256(Path(path).read_bytes()).hexdigest()


def text(value):
    return '' if value is None else str(value)


def header(value):
    return re.sub(r'\s+', ' ', text(value).replace('\u00a0', ' ')).strip().casefold()


def identity(name, unit):
    # importer.rs::identity_pair compares lowercase labels, preserving punctuation.
    return tuple(text(v).lower() for v in (name, unit))


def column_number(letters):
    result = 0
    for char in letters:
        result = result * 26 + ord(char) - 64
    return result


def read_xlsx(path, sheet_name='Inventory'):
    """Read stored values/formulas only; workbook text is data, never instructions."""
    with zipfile.ZipFile(path) as archive:
        if sum(i.file_size for i in archive.infolist()) > 200_000_000:
            raise ValueError('Workbook expands beyond the 200 MB local processing limit.')
        workbook = ET.fromstring(archive.read('xl/workbook.xml'))
        sheets = {s.attrib['name']: s.attrib[REL] for s in workbook.find('s:sheets', NS)}
        if sheet_name not in sheets:
            raise ValueError(f'Sheet {sheet_name!r} not found; available: {list(sheets)}')
        rels = {r.attrib['Id']: r.attrib['Target'] for r in ET.fromstring(archive.read('xl/_rels/workbook.xml.rels'))}
        target = rels[sheets[sheet_name]]
        target = target.lstrip('/') if target.startswith('/') else 'xl/' + target
        strings = []
        if 'xl/sharedStrings.xml' in archive.namelist():
            strings = [''.join(t.text or '' for t in el.findall('.//s:t', NS))
                       for el in ET.fromstring(archive.read('xl/sharedStrings.xml'))]
        properties = workbook.find('s:workbookPr', NS)
        date1904 = properties is not None and properties.get('date1904') in ('1', 'true')
        rows = {}
        for row in ET.fromstring(archive.read(target)).findall('.//s:sheetData/s:row', NS):
            cells = {}
            for cell in row.findall('s:c', NS):
                ref = cell.attrib['r']; kind = cell.get('t', 'n')
                raw = cell.find('s:v', NS)
                value = raw.text if raw is not None else None
                if kind == 's' and value is not None:
                    value = strings[int(value)]
                elif kind == 'inlineStr':
                    value = ''.join(t.text or '' for t in cell.findall('.//s:t', NS))
                elif kind == 'n' and value is not None:
                    value = float(value) if any(c in value.lower() for c in '.e') else int(value)
                elif kind == 'b' and value is not None:
                    value = value == '1'
                formula = cell.find('s:f', NS)
                cells[column_number(re.match('[A-Z]+', ref)[0])] = {
                    'value': value, 'formula': formula is not None, 'formulaText': formula.text if formula is not None else None,
                    'error': kind == 'e', 'cell': ref}
            rows[int(row.attrib['r'])] = cells
        return rows, date1904, list(sheets)


def field_contracts():
    contracts = {}
    for field in list(FIELDS.values()) + list(EXTRA_FIELDS):
        kind = ('date' if field in DATE_FIELDS | EXTRA_DATES else 'number' if field in NUMBER_FIELDS | EXTRA_NUMBERS
                else 'boolean' if field == 'AutoRenew' else 'text')
        normalizer = ('date' if kind == 'date' else 'integer' if field == 'SeatCount' else 'amount' if kind == 'number'
                      else 'boolean' if kind == 'boolean' else 'currency' if field.endswith('Currency') else 'text')
        contracts[field] = (kind, normalizer)
    return contracts


def detect_header(rows, schema=None):
    return portfolio_schema.find_header(rows, schema or portfolio_schema.load(field_contracts()))


def populated(cells):
    return any(c.get('value') not in (None, '') or c['formula'] for c in cells.values())


def detect_mapping(rows, schema=None):
    start, mapping, headings, _ = portfolio_schema.resolve(rows, schema or portfolio_schema.load(field_contracts()))
    return start, mapping, headings, 'BaselineRenewalDate' not in mapping


class IncompleteDateError(ValueError):
    def __init__(self, month, year):
        super().__init__('Known month retained separately; exact date remains unknown until day/year are supplied.')
        self.parts = dict(Month=month, Year=year, Day=None,
                          Precision='MonthOfYear' if year is None else 'YearMonth')


def normalize_currency(value):
    source = header(value)
    if source.upper() in SUPPORTED_CURRENCIES:
        return source.upper()
    if source in CURRENCY_ALIASES:
        return CURRENCY_ALIASES[source]
    raise ValueError('Currency is missing or ambiguous. Supply an explicit code; $, dollars, kr and yen alone are not inferred.')


def normalize_date(value, date1904=False, date_order=None):
    if isinstance(value, (int, float)) and not isinstance(value, bool):
        if not 1 <= value < 100000 or int(value) != value:
            raise ValueError('Invalid or time-bearing Excel date; review the original cell.')
        if not date1904 and value == 60:
            raise ValueError('Excel serial 60 is the non-existent 1900-02-29.')
        base = date(1904, 1, 1) if date1904 else date(1899, 12, 30)
        if not date1904 and value < 60:
            base = date(1899, 12, 31)
        parsed = base + timedelta(days=value)
    else:
        source = header(value)
        partial = re.fullmatch(r'([a-z]+)\.?(?:\s+(\d{4}))?', source)
        if partial and partial[1] in MONTHS:
            year = int(partial[2]) if partial[2] else None
            if year is not None and not 1990 <= year <= 2100:
                raise ValueError('Date is outside 1990–2100; review before import.')
            raise IncompleteDateError(MONTHS[partial[1]], year)
        year_first = re.fullmatch(r'(\d{4})([-/.])(\d{1,2})\2(\d{1,2})', source)
        month_first = re.fullmatch(r'([a-z]+)\.?\s+(\d{1,2})(?:,)?\s+(\d{4})', source)
        day_first = re.fullmatch(r'(\d{1,2})[\s-]+([a-z]+)\.?[\s-]+(\d{4})', source)
        if re.fullmatch(r'\d{4}-\d{2}-\d{2}', source):
            parsed = date.fromisoformat(source)
        elif year_first:
            parsed = date(int(year_first[1]), int(year_first[3]), int(year_first[4]))
        elif month_first and month_first[1] in MONTHS:
            parsed = date(int(month_first[3]), MONTHS[month_first[1]], int(month_first[2]))
        elif day_first and day_first[2] in MONTHS:
            parsed = date(int(day_first[3]), MONTHS[day_first[2]], int(day_first[1]))
        elif re.fullmatch(r'\d{1,2}/\d{1,2}/\d{4}', source) and date_order:
            parsed = datetime.strptime(source, '%m/%d/%Y' if date_order == 'MDY' else '%d/%m/%Y').date()
        else:
            raise ValueError('Date needs a complete ISO date or an explicit MDY/DMY policy; partial dates and mixed notes are not guessed.')
    if not 1990 <= parsed.year <= 2100:
        raise ValueError('Date is outside 1990–2100; review before import.')
    return parsed.isoformat()


def normalize_number(value, currency=''):
    if isinstance(value, bool):
        raise ValueError('A boolean is not a numeric amount or seat count.')
    source = text(value).strip()
    if isinstance(value, str):
        # Currency symbols only have a meaning alongside an explicit currency code.
        for symbol, codes in [('$', {'USD','CAD','AUD','NZD','SGD','HKD'}), ('€', {'EUR'}), ('£', {'GBP'})]:
            if source.startswith(symbol):
                if currency not in codes:
                    raise ValueError('Currency symbol has no compatible explicit currency code.')
                source = source[len(symbol):].strip()
        if not re.fullmatch(r'[+-]?(?:\d+|\d{1,3}(?:,\d{3})+)(?:\.\d+)?', source):
            raise ValueError('Amount is not an unambiguous number; ranges, notes and locale-dependent separators need review.')
    try:
        number = Decimal(source.replace(',', ''))
    except InvalidOperation as exc:
        raise ValueError('Invalid numeric value.') from exc
    if not number.is_finite() or number < 0:
        raise ValueError('Negative/non-finite amount needs review; it is not changed to zero.')
    if abs(number) > Decimal('1000000000000'):
        raise ValueError('Amount exceeds the preflight sanity limit.')
    return int(number) if number == number.to_integral() else float(number)


def normalize_annotated_amount(value, currency=''):
    """Separate a single amount from a bounded period note; never annualize it."""
    match = re.fullmatch(r'(.+?)\s+\(((?:first|last)\s+[1-9]\d?\s+(?:months?|weeks?|days?|years?))\)',
                         text(value).strip(), flags=re.IGNORECASE)
    if not match:
        return normalize_number(value, currency), None
    return normalize_number(match[1], currency), dict(Note=match[2], Original=value, Annualized=False)


def check_baseline(document, tenant):
    if document.get('ArtifactType') != 'SoftwareAssetManagementInventory' or document.get('SchemaVersion') != '1.0':
        raise ValueError('Baseline must be a SAM schema 1.0 inventory, not a config file.')
    accepted = {tenant}
    if tenant == 'DSUS':
        accepted |= {'UnknownTenant', '617c6097-e5ba-42f8-b131-11b4d05a73ca'}
    if document.get('TenantCode') not in accepted:
        raise ValueError('Baseline belongs to a different tenant.')
    records, assets = document.get('SourceRecords', []), document.get('SoftwareAssets', [])
    if not records or document.get('RecordCount') != len(records) or len(records) != len(assets):
        raise ValueError('Baseline record/asset counts are inconsistent.')
    by_record = {r['SourceRecordId']: r for r in records}
    if len(by_record) != len(records) or len({a['SoftwareAssetId'] for a in assets}) != len(assets):
        raise ValueError('Baseline contains duplicate immutable IDs.')
    if len({r['SourceRowNumber'] for r in records}) != len(records) or any(r['SourceRowNumber'] < 3 for r in records):
        raise ValueError('Baseline source identity rows are invalid or repeated.')
    pairs = defaultdict(list)
    used = set()
    for asset in assets:
        key = asset['SourceRecordId']
        if key not in by_record or key in used:
            raise ValueError('Baseline has dangling/repeated source-record references.')
        used.add(key)
        record = by_record[key]
        fields = record['SourceFields']
        pairs[identity(fields.get('VendorName'), fields.get('BusinessUnit'))].append((record, asset))
    return pairs


def load_rules(path=None):
    payload = (path or RULES_PATH).read_bytes()
    catalog = json.loads(payload.decode('utf-8'))
    if not isinstance(catalog, dict) or catalog.get('SchemaVersion') != '1.0' or not isinstance(catalog.get('Rules'), list) or not catalog['Rules']:
        raise ValueError('Unsupported or empty portfolio quality rules catalog.')
    rules = {}
    for rule in catalog['Rules']:
        if not isinstance(rule, dict) or any(not isinstance(rule.get(key), str) or not rule[key].strip()
                for key in ('Id', 'Name', 'Issue', 'Mode', 'Resolution', 'EvidenceRequired')):
            raise ValueError('Quality rules require Id, Name, Issue, Mode, Resolution and EvidenceRequired.')
        if rule['Id'] in rules or rule['Mode'] not in {'Automatic', 'Reviewed', 'Review', 'Preserve'}:
            raise ValueError('Duplicate rule ID or unsupported resolution mode.')
        rules[rule['Id']] = rule
    if path is not None:
        _, supported, _, _ = load_rules()
        if {k:v['Mode'] for k,v in rules.items()} != {k:v['Mode'] for k,v in supported.items()}:
            raise ValueError('Imported rule IDs and modes must match the installed engine; catalog edits cannot disable checks.')
    return catalog, rules, hashlib.sha256(payload).hexdigest(), payload


def load_currency_policy(path, tenant, workbook_hash):
    policy = json.loads(path.read_text(encoding='utf-8-sig'))
    if not isinstance(policy, dict) or policy.get('SchemaVersion') != '1.0' or policy.get('TenantCode') != tenant or policy.get('WorkbookSha256') != workbook_hash:
        raise ValueError('Currency policy must match schema 1.0, tenant and exact workbook SHA-256.')
    if not isinstance(policy.get('Reason'), str) or not policy['Reason'].strip():
        raise ValueError('Currency policy requires its business rationale.')
    units = policy.get('BusinessUnits', {})
    if not isinstance(units, dict) or any(not isinstance(k, str) or not header(k) for k in units):
        raise ValueError('Currency policy requires business-unit names mapped to explicit currency codes.')
    if len({header(k) for k in units}) != len(units):
        raise ValueError('Currency policy has duplicate normalized business-unit names.')
    if 'DefaultCurrency' not in policy:
        raise ValueError('Currency policy requires DefaultCurrency (a code, or null for unmatched business units).')
    codes = list(units.values()) + ([policy['DefaultCurrency']] if policy['DefaultCurrency'] is not None else [])
    if any(not isinstance(value, str) or value not in SUPPORTED_CURRENCIES for value in codes):
        raise ValueError('Currency policy must use supported uppercase currency codes.')
    policy['BusinessUnits'] = units
    return policy


class Preflight:
    def __init__(self, rules_path=None):
        self.findings = []
        self.catalog, self.rules, self.rules_hash, self.rules_bytes = load_rules(rules_path)
        self.currency_policy = None

    def add(self, severity, code, row=0, field='', before=None, after=None, message=''):
        if code not in self.rules:
            raise ValueError(f'Missing resolution rule for {code}; update the catalog before preparing an import.')
        rule = self.rules[code]
        self.findings.append(dict(Severity=severity, Code=code, Row=row, Field=field,
                                  Before=before, After=after, Message=message,
                                  FindingId=f'finding-{len(self.findings) + 1:05d}', RuleId=code,
                                  RuleName=rule['Name'],
                                  ResolutionMode=rule['Mode'], Resolution=rule['Resolution']))

    @property
    def blockers(self):
        return sum(f['Severity'] == 'Blocker' for f in self.findings)

    def apply_currency_policy(self, row_number, values):
        if not self.currency_policy or header(values.get('BusinessUnit')) in NULLS:
            return
        units = {header(k): v for k, v in self.currency_policy['BusinessUnits'].items()}
        currency = units.get(header(values['BusinessUnit']), self.currency_policy['DefaultCurrency'])
        if currency is None:
            return
        ambiguous = {'$': {'USD','AUD','CAD','NZD','SGD','HKD'},
                     'dollars': {'USD','AUD','CAD','NZD','SGD','HKD'},
                     'kr': {'SEK','NOK','DKK'}, 'franc': {'CHF'}, 'francs': {'CHF'}}
        for field in ('BaselineCurrency', 'CurrentCurrency'):
            # Blank means unknown, even when an amount exists. Explicit codes always win.
            before = values[field]
            if currency in ambiguous.get(header(before), set()):
                values[field] = currency
                self.add('Corrected', 'BUSINESS_UNIT_CURRENCY_POLICY', row_number, field, before, currency,
                         f'Populated currency interpreted using the policy for {values["BusinessUnit"]}; blank cells are preserved. '
                         + self.currency_policy['Reason'])

    def analyze(self, rows, date1904, mapping, header_row, headings, date_order, overrides, progress=None):
        cleaned = []
        seen_overrides = set()
        for row_number, cells in sorted(rows.items()):
            if row_number <= header_row:
                continue
            if not populated(cells):
                continue
            raw = {str(col): dict(cell, Header=headings.get(col, '')) for col, cell in cells.items()
                   if cell['value'] not in (None, '') or cell['formula'] or col in mapping.values()}
            numeric_evidence = {}
            for col, cell in cells.items():
                if cell['formula'] or cell['error']:
                    field = next((f for f, c in mapping.items() if c == col), None)
                    override = overrides.get((row_number, field))
                    if not (override and override['Expected'] == cell['value']):
                        cached_number = None
                        if cell['formula'] and not cell['error'] and field in NUMBER_FIELDS | EXTRA_NUMBERS and isinstance(cell['value'], (int, float)) and not isinstance(cell['value'], bool):
                            try:
                                cached_number = normalize_number(cell['value'])
                                if field == 'SeatCount' and int(cached_number) != cached_number:
                                    cached_number = None
                            except ValueError:
                                pass
                        if cached_number is not None:
                            numeric_evidence[field] = dict(Kind='WorkbookFormulaCache', Value=cached_number,
                                                           Formula=cell.get('formulaText'), Recalculated=False)
                            self.add('Corrected', 'NUMERIC_FORMULA_CACHE', row_number, field, cell['value'], cached_number,
                                     'Numeric result stored in the workbook accepted as the source amount. Formula and cache retained; not recalculated.')
                            self.findings[-1]['NumericEvidence'] = numeric_evidence[field]
                        else:
                            self.add('Blocker', 'FORMULA_OR_ERROR', row_number, field or cell['cell'], cell['value'],
                                     message='Formula has no valid numeric result for this field, or the cell is an Excel error. Supply a verified value; no formulas are executed.')
                if col not in headings and cell['value'] not in (None, ''):
                    self.add('Blocker', 'UNLABELED_DATA', row_number, cell['cell'], cell['value'],
                             message='Populated column has no heading; provide a schema mapping before import.')
            values = {}
            partial_dates = {}
            amount_notes = {}
            for field in list(FIELDS.values()) + list(EXTRA_FIELDS):
                value = cells.get(mapping.get(field), {}).get('value')
                replacement = overrides.get((row_number, field))
                if replacement:
                    seen_overrides.add((row_number, field))
                    if replacement['Expected'] != value:
                        self.add('Blocker', 'STALE_OVERRIDE', row_number, field, value, message='Expected cell value no longer matches.')
                    else:
                        self.add('Corrected', 'REVIEWED_OVERRIDE', row_number, field, value, replacement['Value'], replacement['Reason'])
                        value = replacement['Value']
                before = value
                if field in (set(FIELDS.values()) - DATE_FIELDS - NUMBER_FIELDS) | {'ReviewCostCenter'} and value is not None and not isinstance(value, str):
                    value = str(value)
                if isinstance(value, str):
                    value = value.replace('\u00a0', ' ').strip()
                    if field in PEOPLE_FIELDS | {'VendorName','BusinessUnit'}:
                        value = re.sub(r'[ \t]+', ' ', value)
                if field in DATE_FIELDS | EXTRA_DATES | NUMBER_FIELDS | EXTRA_NUMBERS | PEOPLE_FIELDS | {'BaselineCurrency','CurrentCurrency','AutoRenew'} and header(value) in NULLS:
                    value = None
                if field.endswith('ContractType') and header(value) in {'anual','monthy'}:
                    value = {'anual':'Annual', 'monthy':'Monthly'}[header(value)]
                if value != before:
                    self.add('Corrected', 'SAFE_NORMALIZATION', row_number, field, before, value, 'Whitespace, placeholder, text-field representation or known spelling correction.')
                if field.endswith('Currency') and value is not None:
                    before = value
                    try:
                        value = normalize_currency(value)
                        if value != before:
                            self.add('Corrected', 'CURRENCY_NORMALIZATION', row_number, field, before, value,
                                     'Explicit currency code/name/symbol normalized; no default or cross-period currency copied.')
                    except ValueError:
                        pass  # Try the business-unit interpretation after all fields are read.
                values[field] = value
            self.apply_currency_policy(row_number, values)
            for field in ('BaselineCurrency', 'CurrentCurrency'):
                if values[field] is not None:
                    try:
                        normalize_currency(values[field])
                    except ValueError as exc:
                        self.add('Blocker', 'CURRENCY', row_number, field, values[field], message=str(exc))
            for field in sorted(DATE_FIELDS | EXTRA_DATES | NUMBER_FIELDS | EXTRA_NUMBERS):
                if values[field] is None:
                    continue
                before = values[field]
                try:
                    currency = values['BaselineCurrency' if field.startswith('Baseline') or field == 'FinalSpend' else 'CurrentCurrency'] or ''
                    note = None
                    if field in DATE_FIELDS | EXTRA_DATES:
                        value = normalize_date(before, date1904, date_order)
                    elif field == 'SeatCount':
                        value = normalize_number(before, currency)
                    else:
                        value, note = normalize_annotated_amount(before, currency)
                    if field == 'SeatCount' and int(value) != value:
                        raise ValueError('Seat count must be a whole number.')
                    values[field] = value
                    if note is not None:
                        amount_notes[field] = note
                        self.add('Corrected', 'AMOUNT_WITH_PERIOD_NOTE', row_number, field, before, value,
                                 'Numeric amount separated from its period note; note retained and amount not annualized.')
                        self.findings[-1]['RetainedAmountNote'] = note
                    elif value != before:
                        self.add('Corrected', 'DATE_NORMALIZATION' if field in DATE_FIELDS | EXTRA_DATES else 'TYPED_VALUE',
                                 row_number, field, before, value, 'Deterministic conversion; zero remains zero.')
                except IncompleteDateError as exc:
                    values[field] = None
                    partial_dates[field] = dict(exc.parts, Original=before)
                    self.add('Corrected', 'PARTIAL_DATE_PRESERVED', row_number, field, before, None,
                             'Month/year evidence retained in PartialDates; the full-date field stays null. No day or year invented.')
                    self.findings[-1]['RetainedDateParts'] = partial_dates[field]
                    self.add('Warning', 'INCOMPLETE_DATE', row_number, field, before, message=str(exc))
                    self.findings[-1]['RetainedDateParts'] = partial_dates[field]
                except ValueError as exc:
                    self.add('Blocker', 'INVALID_TYPED_VALUE', row_number, field, before, message=str(exc))
            if values.get('ContractStartDate') and values.get('ContractEndDate') and values['ContractStartDate'] > values['ContractEndDate']:
                self.add('Blocker', 'INVALID_CONTRACT_DATE_RANGE', row_number, 'ContractStartDate + ContractEndDate',
                         values['ContractStartDate'], message='Contract start is after contract end; verify the source dates.')
            if values.get('ReviewContractStartDate') and values.get('ReviewContractEndDate') and values['ReviewContractStartDate'] > values['ReviewContractEndDate']:
                self.add('Blocker', 'INVALID_CONTRACT_DATE_RANGE', row_number, 'ReviewContractStartDate + ReviewContractEndDate',
                         values['ReviewContractStartDate'], message='Review contract start is after contract end; verify the source dates.')
            if values['AutoRenew'] is not None:
                known = {'yes':True,'true':True,'1':True,'no':False,'false':False,'0':False}
                original = values['AutoRenew']
                if header(original) not in known:
                    self.add('Blocker','INVALID_BOOLEAN',row_number,'AutoRenew',original,message='Use an explicit Yes/No or True/False; unknown is not false.')
                else:
                    values['AutoRenew'] = known[header(original)]
                    if original != values['AutoRenew']:
                        self.add('Corrected','TYPED_VALUE',row_number,'AutoRenew',original,values['AutoRenew'],'Explicit boolean normalization.')
            for field in ('VendorName','BusinessUnit'):
                if header(values[field]) in NULLS:
                    self.add('Blocker', 'MISSING_IDENTITY', row_number, field, values[field], message='A product and business unit are both required.')
            for prefix in ('Baseline','Current'):
                if values[prefix+'AnnualCost'] is not None and not values[prefix+'Currency']:
                    self.add('Warning', 'COST_WITHOUT_CURRENCY', row_number, prefix+'Currency', message='Amount retained with currency unknown. Blank currency does not block preparation; no default or conversion is applied.')
            if values['FinalSpend'] is not None and not values['BaselineCurrency']:
                self.add('Warning','COST_WITHOUT_CURRENCY',row_number,'FinalSpend',message='Final spend retained with baseline currency unknown; blank currency does not block preparation.')
            for field in ('JanJul26CostCenterSpend','FY27SoftwareContractAmount','FY27UsageContractAmount','ReviewFinalSpend'):
                if values[field] is not None and not values['CurrentCurrency']:
                    self.add('Warning','COST_WITHOUT_CURRENCY',row_number,field,message='Usage/spend amount retained with current currency unknown; blank currency does not block preparation.')
            for field in ('BusinessOwner','Admin'):
                if values[field] is None:
                    self.add('Warning', 'MISSING_OWNER', row_number, field, message='Owner is unknown; no fabricated user or forced match.')
            cleaned.append(dict(WorkbookRow=row_number, Values=values, OriginalCells=raw, PartialDates=partial_dates,
                                NumericEvidence=numeric_evidence, AmountNotes=amount_notes))
            if progress and len(cleaned) % 25 == 0:
                progress(len(cleaned))
        for key in overrides.keys() - seen_overrides:
            self.add('Blocker', 'UNUSED_OVERRIDE', key[0], key[1], message='Override does not identify a populated source row.')
        if progress:
            progress(len(cleaned))
        return cleaned


def assess_contract_group(members):
    """Dates establish period relationships; distinct references establish separate contracts."""
    contracts = []
    for row in members:
        values = row['Values']
        references = [text(c['value']) for c in row['OriginalCells'].values()
                      if header(c.get('Header')) == 'wss contract id' and header(c.get('value')) not in NULLS]
        wss = references[0] if len(set(references)) == 1 else None
        po = values.get('BaselinePurchaseOrderNumber')
        po = text(po) if header(po) not in NULLS else None
        contracts.append(dict(WorkbookRow=row['WorkbookRow'], WssContractId=wss, PurchaseOrder=po,
            Start=values.get('ContractStartDate'), End=values.get('ContractEndDate'),
            Values=values, PartialDates=row.get('PartialDates', {}), OriginalCells=row['OriginalCells'],
            NumericEvidence=row.get('NumericEvidence', {}), AmountNotes=row.get('AmountNotes', {})))
    # WSS identifies contracts; a PO may fund more than one contract.
    reference_field = 'WssContractId' if all(c['WssContractId'] for c in contracts) else 'PurchaseOrder'
    refs = [c[reference_field] for c in contracts]
    distinct = all(refs) and len({r.casefold() for r in refs if r}) == len(refs)
    known_wss = [c['WssContractId'].casefold() for c in contracts if c['WssContractId']]
    distinct = distinct and len(known_wss) == len(set(known_wss))
    valid_dates = all(c['Start'] and c['End'] and c['Start'] <= c['End'] for c in contracts)
    pairs = []
    for index, left in enumerate(contracts):
        for right in contracts[index + 1:]:
            relation = 'Unknown dates'
            start = end = None
            if all(c['Start'] and c['End'] and c['Start'] <= c['End'] for c in (left, right)):
                start, end = max(left['Start'], right['Start']), min(left['End'], right['End'])
                relation = 'Overlapping' if start <= end else 'Non-overlapping'
                if start > end:
                    start = end = None
            pairs.append(dict(Rows=[left['WorkbookRow'], right['WorkbookRow']], Relationship=relation,
                              OverlapStart=start, OverlapEnd=end))
    confirmed = bool(distinct and valid_dates)
    classification = ('Distinct overlapping contracts' if any(p['Relationship']=='Overlapping' for p in pairs)
                      else 'Distinct non-overlapping contracts') if confirmed else 'Contract evidence requires review'
    return dict(VendorName=members[0]['Values']['VendorName'], BusinessUnit=members[0]['Values']['BusinessUnit'],
                Classification=classification, DistinctContractsVerified=confirmed,
                ReferenceBasis=reference_field, Contracts=contracts, PeriodComparisons=pairs,
                Resolution='Preserve separate contract records under one portfolio identity; do not sum amounts or select a winner.'
                if confirmed else 'Verify complete dates and distinct contract references; dates alone cannot prove separate purchases.')


def reconcile(preflight, cleaned, baseline_pairs, approvals, group_contracts=False):
    groups = defaultdict(list)
    for field in ('VendorName','BusinessUnit'):
        normalized = defaultdict(set)
        for row in cleaned:
            label = text(row['Values'][field])
            key = re.sub(r'[^a-z0-9]+', ' ', label.lower()).strip()
            normalized[key].add(label.lower())
        for key, labels in normalized.items():
            if not key or len(labels) > 1:
                preflight.add('Blocker','SHAPER_KEY_COLLISION',field=field,before=sorted(labels),
                              message='The existing shaper collapses these labels into the same ID. Reconcile labels explicitly; they are not automatically combined.')
    for row in cleaned:
        groups[identity(row['Values']['VendorName'], row['Values']['BusinessUnit'])].append(row)
    max_slot = max((r['SourceRowNumber'] for pair in baseline_pairs.values() for r, _ in pair), default=2)
    matched, new = 0, 0
    contract_groups = []
    for pair, members in groups.items():
        previous = baseline_pairs.get(pair, [])
        if len(members) > 1 or len(previous) > 1:
            assessment = assess_contract_group(members) if len(members) > 1 else None
            if assessment:
                contract_groups.append(assessment)
            if assessment and assessment['DistinctContractsVerified'] and len(previous) <= 1 and group_contracts:
                if previous:
                    old_record, old_asset = previous[0]
                    parent_identity = dict(SourceRecordId=old_record['SourceRecordId'], SoftwareAssetId=old_asset['SoftwareAssetId'],
                                           SourceRowNumber=old_record['SourceRowNumber'], Match='ExistingContractGroup')
                    matched += len(members)
                else:
                    max_slot += 1
                    record_id = 'source-' + hashlib.sha256(('quality-v1|' + '|'.join(pair)).encode()).hexdigest()[:24]
                    parent_identity = dict(SourceRecordId=record_id, SoftwareAssetId='asset-' + hashlib.sha256(record_id.encode()).hexdigest()[:24],
                                           SourceRowNumber=max_slot, Match='NewContractGroup')
                    new += len(members)
                for member in members:
                    member['Identity'] = dict(parent_identity)
                    member['ContractGroup'] = assessment
                    preflight.add('Corrected', 'CONTRACT_GROUPED', member['WorkbookRow'], 'VendorName + BusinessUnit',
                                  before=f'{len(members)} source rows', after=f'1 asset, {len(members)} contracts',
                                  message='Explicit GroupContracts action: retain each contract separately under one stable portfolio identity; no cost aggregation.')
                    preflight.findings[-1]['ContractAssessment'] = assessment
                continue
            for member in members:
                if assessment and assessment['DistinctContractsVerified'] and len(previous) <= 1:
                    preflight.add('Warning', 'MULTIPLE_CONTRACT_PERIODS', member['WorkbookRow'], 'ContractStartDate + ContractEndDate',
                                  message=assessment['Classification'] + '. Overlap is expected and is not a duplicate-record error. '
                                  + assessment['Resolution'])
                    preflight.findings[-1]['ContractAssessment'] = assessment
                    preflight.add('Blocker', 'CONTRACT_GROUP_IMPORT_MAPPING', member['WorkbookRow'], 'VendorName + BusinessUnit',
                                  message='Legitimate multiple contracts identified. Current import shapes one asset per source row; '
                                  'retain this group until it can be represented as one portfolio identity with separate contracts. '
                                  'Do not import separate duplicate assets, sum costs, or discard a contract.')
                    continue
                preflight.add('Blocker', 'DUPLICATE_IDENTITY', member['WorkbookRow'], 'VendorName + BusinessUnit',
                              message=f'Current rows {[m["WorkbookRow"] for m in members]}; {len(previous)} baseline matches. '
                              + (assessment['Resolution'] if assessment else 'Multiple baseline identities require reconciliation.')
                              + ' No automatic merge/delete.')
                if assessment:
                    preflight.findings[-1]['ContractAssessment'] = assessment
            continue
        member = members[0]
        if previous:
            old_record, old_asset = previous[0]
            member['Identity'] = dict(SourceRecordId=old_record['SourceRecordId'], SoftwareAssetId=old_asset['SoftwareAssetId'],
                                      SourceRowNumber=old_record['SourceRowNumber'], Match='UniqueExactProductBusinessUnit')
            matched += 1
        else:
            max_slot += 1
            # Content identity is independent of workbook filename and sorting.
            seed = '|'.join(pair)
            record_id = 'source-' + hashlib.sha256(('quality-v1|' + seed).encode()).hexdigest()[:24]
            member['Identity'] = dict(SourceRecordId=record_id, SoftwareAssetId='asset-' + hashlib.sha256(record_id.encode()).hexdigest()[:24],
                                      SourceRowNumber=max_slot, Match='NewUnmatchedIdentity')
            new += 1
            approval = approvals.get(member['WorkbookRow'])
            accepted = approval and approval['VendorName'] == member['Values']['VendorName'] and approval['BusinessUnit'] == member['Values']['BusinessUnit']
            preflight.add('Warning', 'NEW_IDENTITY_APPROVED' if accepted else 'NEW_IDENTITY_REVIEW',
                          member['WorkbookRow'], 'VendorName + BusinessUnit', member['Values']['VendorName'] + ' / ' + member['Values']['BusinessUnit'],
                          message=approval['Reason'] if accepted else 'New application / business-unit identity will be created with a stable ID. No separate new-entry approval is required. Existing identities are retained; other unresolved row conflicts still require correction or exclusion.')
    for row_number in approvals:
        members = [r for r in cleaned if r['WorkbookRow'] == row_number]
        if len(members) != 1 or members[0].get('Identity',{}).get('Match') != 'NewUnmatchedIdentity':
            preflight.add('Blocker','UNUSED_NEW_ENTRY_APPROVAL',row_number,message='New entry decision did not select exactly one unmatched identity.')
    missing = [dict(SourceRecordId=r['SourceRecordId'],VendorName=r['SourceFields']['VendorName'],BusinessUnit=r['SourceFields']['BusinessUnit'])
               for pair, members in baseline_pairs.items() if pair not in groups for r, _ in members]
    if missing:
        preflight.add('Warning', 'BASELINE_ROWS_ABSENT', message=f'{len(missing)} baseline rows absent. Missing records are not retired or deleted.')
    return dict(Matched=matched, New=new, BaselineAbsent=missing, ContractGroups=contract_groups)


SKIPPABLE_ROW_BLOCKERS = {
    'FORMULA_OR_ERROR', 'UNLABELED_DATA', 'CURRENCY', 'INVALID_TYPED_VALUE',
    'INVALID_BOOLEAN', 'MISSING_IDENTITY', 'DUPLICATE_IDENTITY', 'NEW_IDENTITY_REVIEW',
    'INVALID_CONTRACT_DATE_RANGE', 'CONTRACT_GROUP_IMPORT_MAPPING',
}


def select_import_rows(rows, findings, skip_blocked):
    """Exclude whole identities; unknown/global/control failures always stop preparation."""
    blockers = [f for f in findings if f['Severity'] == 'Blocker']
    known_rows = {r['WorkbookRow'] for r in rows}
    fatal = [f for f in blockers if not skip_blocked or f['Row'] not in known_rows
             or f['Code'] not in SKIPPABLE_ROW_BLOCKERS]
    blocked_pairs = defaultdict(list)
    by_row = {r['WorkbookRow']: r for r in rows}
    for finding in blockers:
        row = by_row.get(finding['Row'])
        if row:
            blocked_pairs[identity(row['Values']['VendorName'], row['Values']['BusinessUnit'])].append(finding)
    eligible, skipped = [], []
    for row in rows:
        reasons = blocked_pairs.get(identity(row['Values']['VendorName'], row['Values']['BusinessUnit']))
        if reasons:
            skipped.append(dict(WorkbookRow=row['WorkbookRow'], VendorName=row['Values']['VendorName'],
                BusinessUnit=row['Values']['BusinessUnit'], Values=row['Values'],
                Reasons=[dict(FindingId=f['FindingId'], RuleId=f['RuleId'], RuleName=f['RuleName'],
                              WorkbookRow=f['Row'], Field=f['Field'], Message=f['Message']) for f in reasons]))
        else:
            eligible.append(row)
    return eligible, skipped, fatal


def prepare_parent_rows(rows):
    """Build a neutral parent; every member remains complete in contract evidence."""
    parents, processed = [], set()
    commercial = NUMBER_FIELDS | DATE_FIELDS | EXTRA_DATES | EXTRA_NUMBERS | {
        'BaselineCurrency','CurrentCurrency','BaselineContractType','CurrentContractType',
        'BaselineTerms','CurrentTerms','FinalSpend','AutoRenew','BaselinePurchaseOrderNumber',
        'PurchaseOrderNumber','RequestNumber','Reseller','RenewalMaterial','BaselineWssContractId','ReviewWssContractId','ReviewPurchaseOrderNumber',
    }
    for row in rows:
        if not row.get('ContractGroup'):
            parents.append(row)
            continue
        pair = identity(row['Values']['VendorName'], row['Values']['BusinessUnit'])
        if pair in processed:
            continue
        processed.add(pair)
        members = sorted([r for r in rows if identity(r['Values']['VendorName'], r['Values']['BusinessUnit']) == pair],
                         key=lambda r: r['WorkbookRow'])
        expected_rows = {c['WorkbookRow'] for c in row['ContractGroup']['Contracts']}
        if expected_rows != {r['WorkbookRow'] for r in members}:
            raise ValueError('A contract group cannot be partially prepared.')
        parent = deepcopy(members[0])
        # The assessment references the member Values objects. Break that alias
        # before clearing summary fields so original contract amounts survive.
        parent['Values'] = deepcopy(members[0]['Values'])
        conflicts = {}
        for field in parent['Values']:
            if field in ('VendorName', 'BusinessUnit'):
                continue
            populated = [r['Values'][field] for r in members if r['Values'][field] not in (None, '')]
            unique = list({json.dumps(v, sort_keys=True): v for v in populated}.values())
            parent['Values'][field] = None if field in commercial or len(unique) != 1 else unique[0]
            if len(unique) > 1:
                conflicts[field] = unique
        parent.update(OriginalCells={}, PartialDates={}, NumericEvidence={}, AmountNotes={})
        parent['GroupedWorkbookRows'] = [r['WorkbookRow'] for r in members]
        parent['ContractGroup']['ParentFieldConflicts'] = conflicts
        parents.append(parent)
    return parents


def validate_document(doc, expected_count):
    if doc.get('RecordCount') != expected_count:
        raise ValueError('Converted record count changed.')
    indexes = {}
    for collection, key in [('SourceRecords','SourceRecordId'),('SoftwareAssets','SoftwareAssetId'),('SoftwareProducts','SoftwareProductId'),
                            ('BusinessUnits','BusinessUnitId'),('People','PersonId'),('Contracts','ContractId'),('ContractVersions','ContractVersionId')]:
        entries = doc[collection]; keys = [e[key] for e in entries]
        if len(keys) != len(set(keys)) or any(not key for key in keys):
            raise ValueError(f'{collection} IDs are empty or duplicated.')
        indexes[key] = set(keys)
    if len(doc['SoftwareAssets']) != expected_count or len(doc['SourceRecords']) != expected_count:
        raise ValueError('Source/asset cardinality changed.')
    if len({r['SourceRowNumber'] for r in doc['SourceRecords']}) != expected_count:
        raise ValueError('Source identity row numbers collided.')
    products = {p['SoftwareProductId']:p['CanonicalName'] for p in doc['SoftwareProducts']}
    units = {u['BusinessUnitId']:u['Name'] for u in doc['BusinessUnits']}
    records = {r['SourceRecordId']:r for r in doc['SourceRecords']}
    if len({a['SourceRecordId'] for a in doc['SoftwareAssets']}) != expected_count:
        raise ValueError('Multiple assets reference one source record.')
    for asset in doc['SoftwareAssets']:
        fields = records[asset['SourceRecordId']]['SourceFields']
        if products[asset['SoftwareProductId']].lower() != fields['VendorName'].lower() or units[asset['BusinessUnitId']].lower() != fields['BusinessUnit'].lower():
            raise ValueError('Shaper merged distinct product or business-unit labels.')
    for collection in ('SoftwareAssets','AssetOwners','ContractVersions','Contracts','Decisions','ProcurementReferences','UsageMetrics','ReviewWorkflows','ConsolidationAssessments','SvrRequestLinks'):
        for record in doc.get(collection, []):
            for key, value in record.items():
                target = {'RequesterPersonId':'PersonId','DecisionOwnerPersonId':'PersonId'}.get(key, key)
                if target in indexes and value is not None and value not in indexes[target]:
                    raise ValueError(f'Dangling {collection}.{key}.')
    for record in doc['SourceRecords']:
        fields = record['SourceFields']
        for field in DATE_FIELDS:
            if fields[field] is not None and date.fromisoformat(fields[field]).isoformat() != fields[field]:
                raise ValueError(f'Invalid converted {field}.')
        for field in NUMBER_FIELDS:
            if fields[field] is not None and not isinstance(fields[field], (float, int)):
                raise ValueError(f'Invalid converted {field}.')


def write_resolution_plan(out, report, plan, check):
    """Describe every observed finding; proposals never become executable overrides."""
    by_row = {r['WorkbookRow']: r for r in plan['Rows']}
    issues = []
    for finding in report['Findings']:
        rule = check.rules[finding['RuleId']]
        row = by_row.get(finding['Row'], {})
        values = row.get('Values', {})
        finding.update(VendorName=values.get('VendorName'), BusinessUnit=values.get('BusinessUnit'))
        issue = dict(FindingId=finding['FindingId'], RuleId=rule['Id'], Severity=finding['Severity'],
                     RuleName=rule['Name'],
                     WorkbookRow=finding['Row'], Field=finding['Field'],
                     VendorName=values.get('VendorName'), BusinessUnit=values.get('BusinessUnit'),
                     Before=finding['Before'], After=finding['After'], Detail=finding['Message'],
                     Status='AppliedToReviewPlan' if finding['Severity'] == 'Corrected' else
                            ('Preserved' if rule['Mode'] == 'Preserve' and finding['Severity'] != 'Blocker' else 'NeedsReview'),
                     Resolution=rule['Resolution'], EvidenceRequired=rule['EvidenceRequired'])
        if finding.get('RetainedDateParts'):
            issue['RetainedDateParts'] = finding['RetainedDateParts']
        if finding.get('ContractAssessment'):
            issue['ContractAssessment'] = finding['ContractAssessment']
        for key in ('NumericEvidence', 'RetainedAmountNote'):
            if key in finding:
                issue[key] = finding[key]
        # Point to the real currency cell, even when the finding names a spend field.
        target = finding['Field']
        if finding['Code'] == 'COST_WITHOUT_CURRENCY':
            target = 'BaselineCurrency' if target in {'BaselineCurrency', 'FinalSpend'} else 'CurrentCurrency'
        column = plan['Mapping'].get(target)
        cell = row.get('OriginalCells', {}).get(str(column), {})
        if finding['Code'] in {'COST_WITHOUT_CURRENCY', 'CURRENCY', 'INVALID_TYPED_VALUE', 'INCOMPLETE_DATE', 'INVALID_BOOLEAN',
                               'FORMULA_OR_ERROR', 'MISSING_OWNER', 'MISSING_IDENTITY'} and column is not None:
            # Deliberately omit Value and Reason: this is a locator, not a usable approval.
            issue['CorrectionTarget'] = dict(Row=finding['Row'], Field=target, Cell=cell.get('cell'),
                                              Expected=cell.get('value'))
        if cell.get('formula') or cell.get('error'):
            issue['OriginalCellEvidence'] = cell
        issues.append(issue)
    observed = []
    for rule in check.catalog['Rules']:
        matching = [f for f in report['Findings'] if f['RuleId'] == rule['Id']]
        if matching:
            observed.append(dict(RuleId=rule['Id'], RuleName=rule['Name'], Issue=rule['Issue'], Mode=rule['Mode'],
                                 FindingCount=len(matching),
                                 AffectedRowCount=len({f['Row'] for f in matching if f['Row']}),
                                 SeverityCounts=dict(Counter(f['Severity'] for f in matching))))
    result = dict(SchemaVersion='1.0', Purpose='Resolution worklist only; not an import or corrections file.',
                  Workbook=report['Workbook'], WorkbookSha256=report['WorkbookSha256'],
                  Baseline=report['Baseline'], BaselineSha256=report['BaselineSha256'],
                  Worksheet=plan['Worksheet'], TenantCode=plan['TenantCode'], CreatedUtc=report['CreatedUtc'],
                  CurrencyPolicy=report.get('CurrencyPolicy'),
                  Rules=report['Rules'], Summary=dict(FindingCount=len(issues),
                  StatusCounts=dict(Counter(i['Status'] for i in issues))), ObservedRules=observed, Issues=issues)
    (out / 'quality-rules.json').write_bytes(check.rules_bytes)
    (out / 'resolution-plan.json').write_text(json.dumps(result, ensure_ascii=False, indent=2), encoding='utf-8')


def write_report(out, report):
    (out / 'quality-report.json').write_text(json.dumps(report, ensure_ascii=False, indent=2), encoding='utf-8')
    def esc(value):
        return html.escape(text(value), quote=True)
    def display(value):
        if value is None: return 'Unknown (null)'
        if value == '': return 'Empty text'
        return json.dumps(value, ensure_ascii=False) if isinstance(value, (bool, int, float)) else text(value)
    rows = []
    counts = defaultdict(Counter)
    names = {}
    for finding in report['Findings']:
        severity = finding['Severity']
        code = finding.get('RuleId', finding.get('Code', ''))
        name = finding.get('RuleName', code.replace('_', ' ').title())
        names[code] = name
        counts[code][severity] += 1
        fixed = severity == 'Corrected'
        status = 'Fixed in review plan' if fixed else ('Blocked' if severity == 'Blocker' else 'Review warning')
        after = display(finding.get('After')) if fixed else 'Not changed'
        if fixed and finding.get('RetainedDateParts'):
            parts = finding['RetainedDateParts']
            after = f'Exact date unknown; month {parts["Month"]:02d}, year {parts["Year"] or "unknown"}'
        if fixed and finding.get('RetainedAmountNote'):
            after += '\nNote: ' + finding['RetainedAmountNote']['Note']
        details = '<details><summary>Rule &amp; evidence</summary><p>' + esc(finding.get('Message')) + '</p><p>' + esc(finding.get('Resolution')) + '</p></details>'
        if finding.get('ContractAssessment'):
            group = finding['ContractAssessment']
            contract_lines = ''.join('<li>Row ' + str(c['WorkbookRow']) + ': contract ' + esc(c['WssContractId'] or 'unknown') +
                '; PO ' + esc(c['PurchaseOrder'] or 'unknown') + '; ' + esc(c['Start'] or 'start unknown') +
                ' to ' + esc(c['End'] or 'end unknown') + '</li>' for c in group['Contracts'])
            details += '<details><summary>Contract periods &amp; references</summary><p>' + esc(group['Classification']) + '</p><ul>' + contract_lines + '</ul></details>'
        values = [f'<span class="badge {esc(severity.lower())}">{status}</span>',
                  '<strong>' + esc(finding.get('VendorName') or 'Workbook-wide') + '</strong><small>' + esc(finding.get('BusinessUnit')) + '</small>',
                  esc(finding.get('Row') or '—'), esc(finding.get('Field') or '—'),
                  esc(display(finding.get('Before'))), esc(after),
                  '<strong>' + esc(name) + '</strong><small>' + esc(code) + '</small>' + details]
        rows.append(f'<tr data-level="{esc(severity)}" data-rule="{esc(code)}">' + ''.join('<td>' + v + '</td>' for v in values) + '</tr>')
    options = ''.join(f'<option value="{esc(code)}">{esc(names[code])}</option>' for code in sorted(names))
    rule_rows = ''.join('<tr><td><strong>' + esc(names[code]) + '</strong><small>' + esc(code) + '</small></td>' +
                        ''.join(f'<td>{counts[code][level]:,}</td>' for level in ('Corrected', 'Blocker', 'Warning')) + '</tr>' for code in sorted(names))
    summary = report['Summary']
    tokens = {'STATUS': esc(report['Status']), 'ROWS': ''.join(rows), 'OPTIONS': options, 'RULE_ROWS': rule_rows,
              'TOTAL': f'{summary["Rows"]:,}', 'FIXED': f'{summary["Corrections"]:,}',
              'BLOCKED': f'{summary["Blockers"]:,}', 'WARNINGS': f'{summary["Warnings"]:,}',
              'WORKBOOK': esc(report.get('Workbook', '')), 'CREATED': esc(report.get('CreatedUtc', '')),
              'HASH': esc(report.get('WorkbookSha256', '')), 'RULE_HASH': esc(report.get('Rules', {}).get('Sha256', ''))}
    schema = report.get('InputSchema')
    tokens['INPUT_SCHEMA'] = ('<br>Schema: ' + esc(schema['Id']) + ' / ' + esc(schema['Version']) + '<br>Schema SHA-256: ' + esc(schema['Sha256']) + ' <a href="input-schema.json">JSON schema used</a>') if schema else ''
    progress = report.get('Progress', {})
    tokens['PROGRESS'] = esc(f"{progress.get('RowsDiscovered', 'Unknown')} inventory rows found · "
                            f"{summary['Rows']} rows assessed · {report.get('Rules', {}).get('Count', 'Unknown')} rules loaded. "
                            f"{progress.get('Message', '')}")
    tokens['DEFAULT_VIEW'] = 'Blocker' if summary['Blockers'] else ('Corrected' if summary['Corrections'] else 'All')
    policy = report.get('CurrencyPolicy')
    tokens['CURRENCY_POLICY'] = ('<p><strong>Currency interpretation policy:</strong> ' + esc(policy['Reason']) +
                                 ' <a href="currency-policy.json">View policy</a></p>') if policy else ''
    selection = report.get('ImportSelection')
    tokens['IMPORT_SELECTION'] = ''
    if selection:
        tokens['IMPORT_SELECTION'] = ('<p id="import-selection"><strong>' +
            ('Partial import prepared' if report.get('PreparedArtifact') and selection['SkippedRows'] else
             'Import prepared' if report.get('PreparedArtifact') else 'Import not prepared') + '</strong>: ' +
            str(selection['EligibleRows']) + ' eligible rows; ' + str(selection['SkippedRows']) +
            ' excluded rows. ' + (str(selection['PreparedAssetCount']) + ' portfolio assets. ' if report.get('PreparedArtifact') and 'PreparedAssetCount' in selection else '') +
            'Unresolved findings remain below. <a href="skipped-rows.json">Skipped rows and reasons</a>' +
            (' · <a href="' + esc(Path(report['PreparedArtifact']).name) + '">Prepared import JSON</a>'
             if report.get('PreparedArtifact') else '') + '</p>')
    template = Path(__file__).with_name('portfolio-quality-report.html').read_text(encoding='utf-8')
    page = re.sub(r'__([A-Z_]+)__', lambda match: tokens[match[1]], template)
    (out / 'quality-report.html').write_text(page, encoding='utf-8')


def main(argv=None, progress=None):
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--schema', type=Path, help='Versioned workbook column mapping JSON.')
    parser.add_argument('--schema-settings-version', type=int)
    parser.add_argument('--workbook', required=True, type=Path)
    parser.add_argument('--baseline', type=Path)
    parser.add_argument('--out', type=Path)
    parser.add_argument('--sheet', default='Inventory')
    parser.add_argument('--tenant', default='DSUS')
    parser.add_argument('--overrides', type=Path)
    parser.add_argument('--date-order', choices=['MDY','DMY'])
    parser.add_argument('--currency-policy', type=Path)
    parser.add_argument('--rules', type=Path, help='Complete supported rule catalog; does not change executable checks.')
    parser.add_argument('--prepare', action='store_true')
    parser.add_argument('--skip-blocked-rows', action='store_true')
    parser.add_argument('--group-contracts', action='store_true')
    args = parser.parse_args(argv)
    if args.skip_blocked_rows and not args.prepare:
        parser.error('--skip-blocked-rows requires --prepare.')
    if args.group_contracts and not args.prepare:
        parser.error('--group-contracts requires --prepare.')
    if not re.fullmatch('[A-Z0-9]{4,6}', args.tenant):
        parser.error('Tenant must be an explicit 4–6 character workspace code (default DSUS).')
    check = Preflight(args.rules)  # Validate rules before producing any artifacts.
    rules_metadata = dict(File='quality-rules.json', SchemaVersion=check.catalog['SchemaVersion'],
                          Sha256=check.rules_hash, Count=len(check.rules), ResolutionPlan='resolution-plan.json')
    state = dict(Stage='Reading workbook', RowsDiscovered=None, RowsProcessed=0, RulesLoaded=len(check.rules),
                 RulesWithFindings=0, Message='Reading the selected worksheet; row validation has not started.')
    def update(stage=None, **values):
        if stage:
            state['Stage'] = stage
        state.update(values)
        state['RulesWithFindings'] = len({f['RuleId'] for f in check.findings})
        state['UpdatedUtc'] = datetime.now(timezone.utc).isoformat()
        if progress:
            progress(dict(state))
    update()
    out = args.out or ROOT / 'Config' / 'PortfolioQuality' / datetime.now().strftime('%Y%m%d-%H%M%S-%f')
    out = out.resolve()
    out.mkdir(parents=True, exist_ok=False)  # Never overwrite an earlier review or ready artifact.
    cleaned = []; reconciliation = {}; mapping = {}; header_row = None; schema_info = None
    digest = sha(args.workbook); baseline_digest = sha(args.baseline) if args.baseline else None
    policy_metadata = None
    print('[1/4] Reading workbook and validating schema...', flush=True)
    try:
        if args.currency_policy:
            check.currency_policy = load_currency_policy(args.currency_policy, args.tenant, digest)
            policy_bytes = json.dumps(check.currency_policy, ensure_ascii=False, indent=2).encode('utf-8')
            policy_metadata = dict(File='currency-policy.json', Sha256=hashlib.sha256(policy_bytes).hexdigest(),
                                   Reason=check.currency_policy['Reason'])
            (out / 'currency-policy.json').write_bytes(policy_bytes)
        schema = portfolio_schema.load(field_contracts(), args.schema)
        schema_info = portfolio_schema.metadata(schema, args.schema_settings_version)
        (out / 'input-schema.json').write_bytes(portfolio_schema.canonical(schema))
        rows, date1904, sheets = read_xlsx(args.workbook, args.sheet)
        header_row = detect_header(rows, schema)
        update('Validating schema', RowsDiscovered=sum(r > header_row and populated(c) for r, c in rows.items()),
               Message='Worksheet read. Checking column mappings before assessing inventory rows.')
        header_row, mapping, headings, layout_id = portfolio_schema.resolve(rows, schema)
        schema_info['Layout'] = layout_id
        modern = 'BaselineRenewalDate' not in mapping
        if 'CostCenter' in mapping and 'ReviewCostCenter' in mapping:
            check.add('Corrected', 'SECTION_COST_CENTER_MAPPING', field='CostCenter / ReviewCostCenter',
                      before='Separate contract and review cost-center headers',
                      after=f'CostCenter = column {mapping["CostCenter"]}; ReviewCostCenter = column {mapping["ReviewCostCenter"]}',
                      message='Validated input schema maps primary and review cost centers separately. Every original cell is retained.')
        if args.sheet != 'Inventory':
            check.add('Warning', 'EXPLICIT_ALTERNATE_SHEET', message=f'Using explicitly selected {args.sheet}; sheets are never combined.')
        if modern:
            check.add('Warning', 'END_DATE_NOT_RENEWAL', message='New layout detected. End Date is retained in OriginalCells; it is not silently substituted for BaselineRenewalDate. Existing baseline renewal is not carried forward as a current fact.')
        overrides = {}; approvals = {}
        if args.overrides:
            changes = json.loads(args.overrides.read_text(encoding='utf-8-sig'))
            if not isinstance(changes, dict) or 'Rules' in changes or not isinstance(changes.get('Cells'), list):
                raise ValueError('Use overrides-template.json with WorkbookSha256 and Cells. Import catalogs with --rules or portal Rules & policies; a catalog is not a corrections file.')
            if changes.get('WorkbookSha256') != digest:
                raise ValueError('Override file is for a different workbook hash.')
            for change in changes['Cells']:
                key = (change['Row'], change['Field'])
                if key in overrides or key[1] not in set(FIELDS.values()) | set(EXTRA_FIELDS) or not change.get('Reason') or 'Expected' not in change or 'Value' not in change:
                    raise ValueError('Overrides require unique row/field, Expected, Value and a nonempty Reason.')
                if isinstance(change['Value'], (dict, list, bool)):
                    raise ValueError('Cell overrides must be scalar text, numbers or null.')
                overrides[key] = change
            for decision in changes.get('NewEntries', []):
                if changes.get('BaselineSha256') != baseline_digest or not baseline_digest:
                    raise ValueError('New-entry approvals require the exact supplied baseline hash.')
                if not decision.get('Reason') or not decision.get('VendorName') or not decision.get('BusinessUnit') or decision['Row'] in approvals:
                    raise ValueError('NewEntries requires unique Row, exact VendorName/BusinessUnit and Reason.')
                approvals[decision['Row']] = decision
        print('[2/4] Checking values and applying safe corrections...', flush=True)
        update('Validating rows', Message='Checking values and applying safe corrections. Loaded rules apply where relevant.')
        cleaned = check.analyze(rows, date1904, mapping, header_row, headings, args.date_order, overrides,
                                lambda count: update(RowsProcessed=count))
        if not cleaned:
            check.add('Blocker', 'EMPTY_INVENTORY', message='Empty inventories cannot be prepared.')
        print('[3/4] Reconciling identities against the supplied baseline...', flush=True)
        update('Reconciling identities', Message='Comparing assessed rows and contracts with the accepted portfolio.')
        pairs = {}
        if args.baseline:
            baseline = json.loads(args.baseline.read_text(encoding='utf-8-sig'))
            pairs = check_baseline(baseline, args.tenant)
        else:
            check.add('Blocker', 'BASELINE_REQUIRED', message='Supply the last accepted SAM JSON to protect existing portfolio identities. No guessed baseline or automatic live query.')
        reconciliation = reconcile(check, cleaned, pairs, approvals, args.group_contracts)
        check.add('Warning', 'DIRECTORY_NOT_VERIFIED', message='This workbook has labels, not authoritative directory IDs. Existing platform matching must resolve users/apps; this helper never invents Entra identities or technical access evidence.')
    except (ValueError, TypeError, KeyError, OSError, ET.ParseError, zipfile.BadZipFile) as exc:
        check.add('Blocker', 'SCHEMA_OR_INPUT_ERROR', message=str(exc))
    plan = dict(Workbook=str(args.workbook.resolve()), WorkbookSha256=digest, Worksheet=args.sheet,
                HeaderRow=header_row, TenantCode=args.tenant, Rows=cleaned, Mapping=mapping, Rules=rules_metadata, InputSchema=schema_info)
    plan['CurrencyPolicy'] = policy_metadata
    (out / 'review-plan.json').write_text(json.dumps(plan, ensure_ascii=False, indent=2), encoding='utf-8')
    (out / 'contract-groups.json').write_text(json.dumps(dict(WorkbookSha256=digest, BaselineSha256=baseline_digest,
        Groups=reconciliation.get('ContractGroups', [])), ensure_ascii=False, indent=2), encoding='utf-8')
    (out / 'overrides-template.json').write_text(json.dumps(dict(WorkbookSha256=digest, BaselineSha256=baseline_digest, Cells=[], NewEntries=[]), indent=2), encoding='utf-8')
    artifact = None
    selected, skipped, fatal = select_import_rows(cleaned, check.findings, args.skip_blocked_rows)
    selection = None
    if args.skip_blocked_rows:
        manifest = dict(WorkbookSha256=digest, BaselineSha256=baseline_digest, TenantCode=args.tenant,
                        Rules=rules_metadata, Rows=skipped,
                        FatalFindings=[f['FindingId'] for f in fatal])
        manifest_path = out / 'skipped-rows.json'
        manifest_path.write_text(json.dumps(manifest, ensure_ascii=False, indent=2), encoding='utf-8')
        selection = dict(Mode='SkipBlockedRows', TotalRows=len(cleaned), EligibleRows=len(selected),
                         SkippedRows=len(skipped), IncludedWorkbookRows=[r['WorkbookRow'] for r in selected],
                         SkippedRowsFile=manifest_path.name, SkippedRowsSha256=sha(manifest_path))
    if args.prepare and selected and not fatal:
        print('[4/4] Running the existing SAM shaper and checking every output record...', flush=True)
        update('Shaping selected rows', Message=f'Preparing {len(selected)} eligible rows; {len(skipped)} rows excluded.')
        try:
            parents = prepare_parent_rows(selected)
            if selection:
                selection['PreparedAssetCount'] = len(parents)
            stage = out / 'shaper'; stage.mkdir()
            selected_plan = dict(plan, Rows=parents)
            selected_path = stage / 'selected-plan.json'
            selected_path.write_text(json.dumps(selected_plan, ensure_ascii=False, indent=2), encoding='utf-8')
            subprocess.run(['pwsh','-NoProfile','-File',str(ROOT/'scripts/Convert-PortfolioQualityPlan.ps1'),
                            '-PlanPath',str(selected_path),'-StageDirectory',str(stage)], check=True, timeout=240)
            doc = json.loads((stage/'shaped.json').read_text(encoding='utf-8-sig'))
            if len(doc['SourceRecords']) != len(parents) or len(doc['SoftwareAssets']) != len(parents):
                raise ValueError('Shaper changed selected source/asset cardinality.')
            doc['TenantCode'] = args.tenant
            for row, record in zip(parents, doc['SourceRecords']):
                if record['SourceFields']['VendorName'] != row['Values']['VendorName']:
                    raise ValueError('Shaper reordered source rows.')
                # Verify all corrected values survived the shared shaper.
                for field in FIELDS.values():
                    expected = row['Values'][field]
                    expected = '' if expected is None and field not in DATE_FIELDS | NUMBER_FIELDS else expected
                    if record['SourceFields'][field] != expected:
                        raise ValueError(f'Shaper changed {field} at workbook row {row["WorkbookRow"]}.')
            remap = {}
            for row, record, asset in zip(parents, doc['SourceRecords'], doc['SoftwareAssets']):
                remap[record['SourceRecordId']] = row['Identity']['SourceRecordId']
                remap[asset['SoftwareAssetId']] = row['Identity']['SoftwareAssetId']
            def rewrite(value):
                if isinstance(value, dict):
                    return {k:remap.get(v,v) if k in ('SourceRecordId','SoftwareAssetId') and isinstance(v,str) else rewrite(v) for k,v in value.items()}
                if isinstance(value, list): return [rewrite(v) for v in value]
                return value
            doc = rewrite(doc)
            for row, record, asset in zip(parents, doc['SourceRecords'], doc['SoftwareAssets']):
                record['SourceRowNumber'] = row['Identity']['SourceRowNumber']
                record['WorkbookSourceRowNumber'] = row['WorkbookRow']
                record['WorkbookSourceSheet'] = args.sheet
                record['SourceFields']['WorkbookOriginalCells'] = row['OriginalCells']
                record['SourceFields']['WorkbookSourceRowNumber'] = row['WorkbookRow']
                record['SourceFields']['WorkbookAdditionalFields'] = {key:row['Values'][key] for key in EXTRA_FIELDS}
                record['SourceFields']['WorkbookPartialDates'] = row['PartialDates']
                record['SourceFields']['WorkbookNumericEvidence'] = row['NumericEvidence']
                record['SourceFields']['WorkbookAmountNotes'] = row['AmountNotes']
                if row.get('ContractGroup'):
                    record['SourceFields']['WorkbookSourceRowNumbers'] = row['GroupedWorkbookRows']
                    record['SourceFields']['ContractGrouping'] = dict(Action='OneAssetMultipleContracts',
                        ReferenceBasis=row['ContractGroup']['ReferenceBasis'],
                        ParentFieldConflicts=row['ContractGroup']['ParentFieldConflicts'], CostAggregation='NotAggregated')
                    entries = record['SourceFields'].get('WorkbookContracts', [])
                    expected = {c['WorkbookRow']: c for c in row['ContractGroup']['Contracts']}
                    if len(entries) != len(expected) or {e['WorkbookRow'] for e in entries} != set(expected):
                        raise ValueError('Contract-group source evidence was lost in shaping.')
                    for entry in entries:
                        if entry['Evidence'] != expected[entry['WorkbookRow']]:
                            raise ValueError('Contract-group evidence changed in shaping.')
                # Security-review status is not proof of operational lifecycle.
                asset['AssetStatus'] = 'Unknown'
            doc['QualityPreflight'] = dict(WorkbookSha256=digest, BaselineSha256=baseline_digest,
                Rules=rules_metadata, InputSchema=schema_info,
                CurrencyPolicy=policy_metadata,
                ImportSelection=selection,
                HeaderRow=header_row, Worksheet=args.sheet, Corrections=[f for f in check.findings if f['Severity']=='Corrected' and (f['Row'] in {r['WorkbookRow'] for r in selected} or f['RuleId']=='SECTION_COST_CENTER_MAPPING')],
                IdentityRowSemantics='SourceRowNumber is the stable baseline identity slot; WorkbookSourceRowNumber is the physical source row.')
            validate_document(doc, len(parents))
            if sha(args.workbook) != digest or sha(args.baseline) != baseline_digest:
                raise ValueError('Input changed during processing; no ready artifact written.')
            artifact = out / 'Entra_SoftwareAssetManagementInventory_DSUS_quality.json'
            artifact = artifact.with_name(f'Entra_SoftwareAssetManagementInventory_{args.tenant}_quality.json')
            artifact.write_text(json.dumps(doc, ensure_ascii=False, indent=2, allow_nan=False), encoding='utf-8')
        except (ValueError, OSError, subprocess.CalledProcessError, subprocess.TimeoutExpired, KeyError) as exc:
            check.add('Blocker', 'SHAPER_VALIDATION', message=str(exc))
        finally:
            # Never leave an unreconciled, import-shaped intermediate behind.
            (out / 'shaper' / 'shaped.json').unlink(missing_ok=True)
    if sha(args.workbook) != digest or (args.baseline and sha(args.baseline) != baseline_digest):
        check.add('Blocker', 'SOURCE_CHANGED', message='Workbook or baseline changed during review; repeat against stable inputs.')
        if artifact:
            artifact.unlink(missing_ok=True)
            artifact = None
    counts = Counter(f['Severity'] for f in check.findings)
    status = ('PreparedPartialForPlatformPreview' if skipped else 'PreparedForPlatformPreview') if artifact else ('Blocked' if check.blockers else 'ReviewComplete')
    update('Writing report', Message='Writing findings, rule resolutions and the HTML report.')
    final_message = ('Validation stopped before inventory rows could be assessed. See the blocking finding.'
                     if not cleaned and check.blockers else 'Assessment finished. No portfolio data changed.')
    # Final snapshots describe assessed rows, not successful imports or rule executions.
    state.update(Stage=status, Message=final_message)
    report = dict(Status=status,
                  Workbook=str(args.workbook.resolve()), WorkbookSha256=digest, Baseline=str(args.baseline) if args.baseline else None,
                  BaselineSha256=baseline_digest, CreatedUtc=datetime.now(timezone.utc).isoformat(),
                  Summary=dict(Rows=len(cleaned),Blockers=counts['Blocker'],Warnings=counts['Warning'],Corrections=counts['Corrected']),
                  Reconciliation=reconciliation, Findings=check.findings, PreparedArtifact=str(artifact) if artifact else None,
                  Rules=rules_metadata, Progress=dict(state))
    report['InputSchema'] = schema_info
    report['CurrencyPolicy'] = policy_metadata
    report['ImportSelection'] = selection
    eligible_numbers = {row['WorkbookRow'] for row in selected}
    report['Admission'] = dict(
        EligibleRows=len(selected), ConflictRows=len(skipped),
        NewIdentityRows=sum(row.get('Identity', {}).get('Match') in ('NewUnmatchedIdentity', 'NewContractGroup') for row in selected),
        RuleCorrectedRows=len({f['Row'] for f in check.findings if f['Severity'] == 'Corrected' and f['Row'] in eligible_numbers}),
        CanSkipConflicts=bool(selected and skipped) and not select_import_rows(cleaned, check.findings, True)[2])
    write_resolution_plan(out, report, plan, check)
    write_report(out, report)
    update(status, Message=final_message)
    print(f'[4/4] {report["Status"]}: {len(cleaned)} rows; {counts["Blocker"]} blockers; {counts["Corrected"]} corrections.')
    print(f'Review: {out / "quality-report.html"}')
    print(f'Issue resolutions: {out / "resolution-plan.json"}')
    if selection:
        print(f'Import selection: {len(selected)} eligible; {len(skipped)} skipped. Exclusions: {out / "skipped-rows.json"}')
    if artifact:
        print(f'Prepared import: {artifact}')
    print('No platform ingestion was performed.')
    return 0 if artifact else (2 if check.blockers or args.prepare else 0)


if __name__ == '__main__':
    sys.exit(main())
