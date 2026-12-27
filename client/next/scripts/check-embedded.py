"""Verify the exact Classic and Next bytes in a release binary before signing or packing."""
from pathlib import Path
import mmap
import sys

client = Path(__file__).resolve().parents[2]
web = client / 'next' / 'dist' / 'web'
binary = Path(sys.argv[1])
wasm, = web.glob('nsh.*.wasm')
# Classic also probes Next's marker. Searching for the marker alone would
# accept a binary containing only Classic. RustEmbed stores these files intact.
with binary.open('rb') as file, mmap.mmap(file.fileno(), 0, access=mmap.ACCESS_READ) as view:
    for asset in [client / 'static/index.html', web / 'index.html', web / 'workspace.html', web / 'realm.html', wasm]:
        content = asset.read_bytes()
        if not content or view.find(content) < 0:
            sys.exit(f'{binary} is missing {asset.relative_to(client)}')
print(f'Verified Classic and Next in {binary}')
