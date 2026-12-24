"""Create the local source/deployment ZIP, excluding secrets, caches and build outputs."""
import hashlib,json,pathlib,zipfile
ROOT=pathlib.Path(__file__).resolve().parents[1]
DIRECTORIES={'application','bicep','bootstrap','config','gateway','kubernetes','scripts','tests','verification','collateral'}
def release_files():
    for path in sorted(ROOT.rglob('*')):
        if not path.is_file(): continue
        rel=path.relative_to(ROOT)
        if rel.name=='PACKAGE-MANIFEST.json' or '__pycache__' in rel.parts: continue
        if any(rel.name.endswith(x) for x in ['.local.json','.parameters.json','.pyc','.pem','.key']): continue
        if len(rel.parts)>1 and rel.parts[0] not in DIRECTORIES: continue
        if len(rel.parts)==1 and path.suffix!='.md' and rel.name!='.gitignore': continue
        yield path,rel.as_posix()

files=list(release_files())
manifest={'packageVersion':3,'edition':'recipient-v1','files':{name:hashlib.sha256(path.read_bytes()).hexdigest() for path,name in files}}
manifest_path=ROOT/'PACKAGE-MANIFEST.json'
manifest_path.write_text(json.dumps(manifest,indent=2),encoding='utf-8')
files.append((manifest_path,'PACKAGE-MANIFEST.json'))
archive=ROOT.parent/'Collector-Deployment-Bicep-Package-v3.zip'
with zipfile.ZipFile(archive,'w',zipfile.ZIP_DEFLATED,compresslevel=9) as bundle:
    for path,name in files: bundle.write(path,'collector-deployment/'+name)
with zipfile.ZipFile(archive) as bundle:
    assert bundle.testzip() is None
    assert len(bundle.namelist())==len(files)
    for name,expected in manifest['files'].items():
        assert hashlib.sha256(bundle.read('collector-deployment/'+name)).hexdigest()==expected,name
digest=hashlib.sha256(archive.read_bytes()).hexdigest()
archive.with_suffix('.zip.sha256').write_text(digest+'  '+archive.name+'\n')
print(json.dumps({'archive':str(archive),'files':len(files),'bytes':archive.stat().st_size,'sha256':digest}))
