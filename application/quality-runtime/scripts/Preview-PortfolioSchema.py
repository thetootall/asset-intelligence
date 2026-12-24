"""Bounded JSON stdin/stdout adapter for schema validation and mapping preview."""
import json
import sys
import zipfile
import xml.etree.ElementTree as ET
from pathlib import Path
import portfolio_quality as quality
import portfolio_schema as schema


def main():
    try:
        value = json.loads(sys.stdin.read(256001))
        candidate = schema.validate(value['schema'], quality.field_contracts())
        result = dict(valid=True, schema=schema.metadata(candidate))
        if len(sys.argv) == 2:
            path = Path(sys.argv[1])
            rows, _, _ = quality.read_xlsx(path, value['sheet'])
            start, mapping, headings, layout = schema.resolve(rows, candidate)
            result.update(workbook_sha256=quality.sha(path), header_row=start, layout=layout,
                          rows=sum(r > start and quality.populated(c) for r,c in rows.items()),
                          mappings=[dict(field=f, column=mapping.get(f), header=headings.get(mapping.get(f)),
                                         type=d['Type'], normalizer=d['Normalizer'], required=d['Required'],
                                         section=next(l for l in candidate['Layouts'] if l['Id']==layout)['Mappings'].get(f,{}).get('Section'))
                                    for f,d in candidate['Fields'].items()])
        print(json.dumps(result))
    except (ValueError, KeyError, TypeError, OSError, zipfile.BadZipFile, ET.ParseError) as error:
        print(json.dumps(dict(valid=False, message=str(error))))
        return 2
    return 0


if __name__ == '__main__':
    sys.exit(main())
