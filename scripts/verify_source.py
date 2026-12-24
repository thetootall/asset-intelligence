"""Verify the bundled application against its recipient source manifest."""
import argparse, hashlib, json, pathlib
from prepare_source import PIN

def verify(source):
    source=pathlib.Path(source)
    manifest=json.loads((source/'recipient-build.json').read_text())
    if manifest['sourceCommit']!=PIN or manifest['edition']!='recipient-v1':
        raise ValueError('Source edition or commit mismatch')
    for name,expected in manifest['files'].items():
        path=(source/name).resolve()
        if not path.is_relative_to(source.resolve()) or hashlib.sha256(path.read_bytes()).hexdigest()!=expected:
            raise ValueError('Source manifest mismatch: '+name)
    actual={p.relative_to(source).as_posix() for p in source.rglob('*') if p.is_file()}
    if actual!=set(manifest['files'])|{'recipient-build.json'}:
        raise ValueError('Unexpected file in release context')
    print('Verified recipient source: '+str(len(manifest['files']))+' files. No deployment.')

if __name__=='__main__':
    p=argparse.ArgumentParser(description=__doc__); p.add_argument('--source',required=True)
    verify(p.parse_args().source)
