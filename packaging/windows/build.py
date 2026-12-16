"""Build with Python 3.10+ and NSIS 3.08. Run from the repository root."""
import struct, os, uuid, shutil
import hashlib, json, subprocess, zipfile
from pathlib import Path
r = Path(__file__).resolve().parents[2]
work = r/'target/setup-r4'
work.mkdir(parents=True,exist_ok=True)
archive=r/'dist/WiParse-1.2.7-20261216-Windows-x64-MCP-a6b53ee6.zip'
digest=hashlib.sha256(archive.read_bytes()).hexdigest()
assert digest=='8de8fe86e28157defbad96288100bbd0138917dd754835e3a29a3041d2889141'
with zipfile.ZipFile(archive) as z:
    base=archive.stem+'/'
    data=z.read(base+'release-manifest.json')
    m=json.loads(data)
    assert len(m['plugins'])==9 and m['mcp_tools']==10 and m['build_id'].endswith('a6b53ee60d6567fa')
    files={x['path']:x['sha256'] for x in m['files']}
    files['release-manifest.json']=hashlib.sha256(data).hexdigest()
    assert len(z.namelist())==len(files)==len({k.casefold() for k in files})
    for n,h in files.items():
        assert not set(n.split('/')) & {'','.','..'} and ':' not in n and '\\' not in n
        assert hashlib.sha256(z.read(base+n)).hexdigest()==h,n
    (work/'WiParse.ico').write_bytes(z.read(base+'Icon/WiParse.ico'))

src=Path(__file__).parent
def sha(b): return hashlib.sha256(b).hexdigest()
def pair(binary,symbols):
    assert symbols.startswith(b'Microsoft C/C++ MSF 7.00')
    block_size, _, _, directory_size, _, block_map = struct.unpack_from('<6I', symbols, 32)
    count = (directory_size + block_size - 1)//block_size
    blocks = struct.unpack_from('<' + 'I'*count, symbols, block_map*block_size)
    directory = b''.join(symbols[b*block_size:(b+1)*block_size] for b in blocks)[:directory_size]
    streams = struct.unpack_from('<I', directory)[0]
    sizes = struct.unpack_from('<' + 'I'*streams, directory, 4)
    pos = 4 + 4*streams
    for index, size in enumerate(sizes):
        num = 0 if size == 0xffffffff else (size + block_size - 1)//block_size
        stream_blocks = struct.unpack_from('<' + 'I'*num, directory, pos)
        pos += 4*num
        if index == 1:
            info = b''.join(symbols[b*block_size:(b+1)*block_size] for b in stream_blocks)[:size]
            break
    age = struct.unpack_from('<I', info, 8)[0]
    guid = info[12:28]
    assert b'RSDS' + guid + struct.pack('<I', age) in binary, "GUI symbol mismatch"

    return dict(guid=str(uuid.UUID(bytes_le=guid)), age=age, path='symbols/wiparse_gui.pdb',sha256=sha(symbols))
run=lambda args:subprocess.run(args,check=True,cwd=r)
node=r/'mcp/wiparse/node_modules/typescript/bin/tsc'
run(['node',node,'-p','mcp/wiparse/tsconfig.json'])
run(['cargo','build','--locked','--offline','--release','--manifest-path',src/'config/Cargo.toml','--target-dir',work/'helper'])
shutil.copyfile(work/'helper/release/check-codex.exe',work/'check-codex.exe')
run([Path(os.environ['WINDIR'])/'Microsoft.NET/Framework64/v4.0.30319/csc.exe','/nologo','/target:winexe','/platform:x64','/optimize+','/win32icon:'+str(work/'WiParse.ico'),'/out:'+str(work/'WiParse.exe'),src/'Launcher.cs'])
binary=(r/'target/release/wiparse-gui.exe').read_bytes()
symbols=(r/'target/release/wiparse_gui.pdb').read_bytes()
build='d33595cad4a2/release/88c5c0addf6ba878'
assert build.encode() in binary
m['build_id']=build
m['gui_sha256']=m['binary_sha256']['WiParse.exe']=sha(binary)
m['symbols']['WiParse.exe']=pair(binary,symbols)
m['source_freeze_sha256']=sha((r/'docs/verification/windows-setup-r3-20261216/gui-source.sha256').read_bytes())
m['packaging_notes'].append('Setup R4: local read-only MCP and per-client stdio sessions.')
patch={'bin/WiParse.exe':binary,'symbols/wiparse_gui.pdb':symbols}
for ext in ['js','d.ts']:
    for name in ['index','server']:
        f='mcp/wiparse/dist/'+name+'.'+ext
        patch[f]=(r/f).read_bytes()
patch['mcp/wiparse/src/index.ts']=(r/'mcp/wiparse/src/index.ts').read_bytes()
patch['mcp/wiparse/src/server.ts']=(r/'mcp/wiparse/src/server.ts').read_bytes()
payload=work/'payload.zip'
files.update({n:sha(b) for n,b in patch.items()})
with zipfile.ZipFile(archive) as z,zipfile.ZipFile(payload,'w',zipfile.ZIP_DEFLATED,compresslevel=3) as w:
    m['files']=[]
    for n in sorted(files):
        if n=='release-manifest.json':continue
        data=patch[n] if n in patch else z.read(base+n)
        if n in ('docs/release-notes.md','README-更新与使用.md'):
            data=data.replace(b'd33595cad4a2/release/a6b53ee60d6567fa',build.encode())
            files[n]=sha(data)
        assert sha(data)==files[n]
        m['files'].append(dict(path=n,size=len(data),sha256=files[n]))
        w.writestr('WiParse/'+n,data)
    data=json.dumps(m,ensure_ascii=False,indent=2).encode()
    files['release-manifest.json']=sha(data)
    w.writestr('WiParse/release-manifest.json',data)
(work/'payload.sha256').write_text(sha(payload.read_bytes()),encoding='ascii')
print('R4',build,'symbols',m['symbols']['WiParse.exe'],'payload',sha(payload.read_bytes()))
files['WiParse.exe']=sha((work/'WiParse.exe').read_bytes())
for name in ['WiParse-Launch.ps1','安装与维护.txt','mcp-host.cjs','mcp-agent.cjs']:
    files['scripts/'+name]=hashlib.sha256(Path(__file__).with_name(name).read_bytes()).hexdigest()
(work/'files.json').write_text(json.dumps([{'path':k,'hash':v} for k,v in files.items()],ensure_ascii=False),encoding='utf8')
print('SHA-256',digest,'validated',len(files),'including installer additions',flush=True)
subprocess.run(['makensis.exe','/V3',str(Path(__file__).with_name('WiParse.nsi'))],check=True)

