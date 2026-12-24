"""Bounded portal adapter. Uses the same rules, report and SAM shaper as the CLI."""
import json
import sys
import zipfile
from pathlib import Path
import portfolio_quality

def main(directory):
    directory = Path(directory).resolve()
    workbook = directory / 'workbook.xlsx'
    with zipfile.ZipFile(workbook) as archive:
        entries = archive.infolist()
        if len(entries) > 10000 or sum(e.file_size for e in entries) > 128 * 1024 * 1024:
            raise ValueError('Workbook exceeds the supported expanded size.')
    options = json.loads((directory / 'options.json').read_text(encoding='utf-8'))
    args = ['--workbook', str(workbook), '--baseline', str(directory / 'baseline.json'),
            '--out', str(directory / 'result'), '--tenant', 'DSUS', '--sheet', options['sheet'], '--prepare']
    if options.get('skip_blocked_rows'): args.append('--skip-blocked-rows')
    if options.get('group_contracts'): args.append('--group-contracts')
    if options.get('date_order'): args.extend(['--date-order', options['date_order']])
    if options.get('input_schema'):
        schema = directory / 'input-schema.json'
        schema.write_text(json.dumps(options['input_schema']), encoding='utf-8')
        args.extend(['--schema', str(schema)])
    if options.get('schema_settings_version') is not None:
        args.extend(['--schema-settings-version', str(options['schema_settings_version'])])
    if options.get('rules'):
        rules = directory / 'rules.json'
        rules.write_text(json.dumps(options['rules'],ensure_ascii=False,sort_keys=True,separators=(',',':')),encoding='utf-8')
        args.extend(['--rules',str(rules)])
    if options.get('overrides'):
        override = directory / 'overrides.json'
        override.write_text(json.dumps(options['overrides']), encoding='utf-8')
        args.extend(['--overrides', str(override)])
    if options.get('currency_policy'):
        policy = directory / 'currency-policy.json'
        policy.write_text(json.dumps(options['currency_policy']), encoding='utf-8')
        args.extend(['--currency-policy', str(policy)])
    def progress(value):
        pending = directory / 'progress.pending.json'
        pending.write_text(json.dumps(value), encoding='utf-8')
        pending.replace(directory / 'progress.json')
    return portfolio_quality.main(args, progress=progress)

if __name__ == '__main__':
    sys.exit(main(sys.argv[1]))
