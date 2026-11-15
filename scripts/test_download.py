import hashlib, random, struct, sys
import requests, zstandard
import os

auth = None
if os.environ.get("CDN_USER"):
    auth = (os.environ["CDN_USER"], os.environ["CDN_PASS"])

base = sys.argv[1]  # .../fork/<fork>/version/<version>

lines = requests.get(f"{base}/manifest", auth=auth).text.splitlines()
assert lines[0] == "Robust Content Manifest 1"
entries = [line.split(" ", 1) for line in lines[1:]]

random.seed(0)
indices = range(len(entries))
body = b"".join(struct.pack("<i", i) for i in indices)
resp = requests.post(
    f"{base}/download",
    data=body,
    headers={
        "Content-Type": "application/octet-stream",
        "X-Robust-Download-Protocol": "1",
    },
    auth=auth
)
try:
    resp.raise_for_status()
except:
    print(resp.content)
    exit(1)
data = resp.content

(flags,) = struct.unpack_from("<i", data, 0)
pre_compressed = flags & 1
pos = 4
dctx = zstandard.ZstdDecompressor()

for i in indices:
    (size,) = struct.unpack_from("<i", data, pos)
    pos += 4
    clen = 0
    if pre_compressed:
        (clen,) = struct.unpack_from("<i", data, pos)
        pos += 4
    n = clen or size
    blob = data[pos:pos + n]
    pos += n
    if clen:
        if blob[:4] != b"\x28\xb5\x2f\xfd":
            print(f"bad frame: idx={i} size={size} clen={clen} head={blob[:8].hex()}")
            raise SystemExit(1)
        blob = dctx.decompress(blob, max_output_size=size)
    name = entries[i][1]
    assert len(blob) == size, f"size mismatch: {name}"
    digest = hashlib.blake2b(blob, digest_size=32).hexdigest().upper()
    if digest != entries[i][0]:
        h = entries[i][0]
        print(f"idx={i} name={name} size={size} clen={clen}")
        print(f"hash={h}")
        print(f"path=blobs/{h[0:2].lower()}/{h[2:4].lower()}/{h.lower()}")
    assert digest == entries[i][0], f"hash mismatch: {name}"

assert pos == len(data), "trailing bytes in response"
print(f"ok: {len(indices)} files, {len(data)} bytes")
