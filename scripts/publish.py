#!/usr/bin/env python3
# /// script
# requires-python = ">=3.9"
# dependencies = ["requests", "zstandard"]
# ///
import argparse
import hashlib
import http.server
import io
import json
import os
import socket
import struct
import sys
import tempfile
import threading
import time
import urllib.parse
import zipfile

import requests


def log(msg):
    print(msg, file=sys.stderr, flush=True)


def die(msg):
    log(f"error: {msg}")
    sys.exit(1)


def check(resp, what):
    if resp.status_code >= 300:
        die(f"{what}: {resp.status_code} {resp.text.strip()}")
    return resp


def mib(n):
    return f"{n / 1048576:.1f} MiB"


def parse_files(specs):
    out = []
    for spec in specs:
        path, _, name = spec.partition("=")
        if not os.path.isfile(path):
            die(f"no such file: {path}")
        out.append((path, name or os.path.basename(path)))
    return out


def zip_dir(src, dest):
    with zipfile.ZipFile(dest, "w", zipfile.ZIP_DEFLATED) as z:
        for root, _, files in os.walk(src):
            for f in sorted(files):
                full = os.path.join(root, f)
                z.write(full, os.path.relpath(full, src).replace(os.sep, "/"))


def fake_files(tmp, client, server):
    c = os.path.join(tmp, f"{client}.zip")
    with zipfile.ZipFile(c, "w", zipfile.ZIP_DEFLATED) as z:
        z.writestr("Resources/test.txt", "test content")
        z.writestr("Resources/Prototypes/fake.yml", f"- type: entity\n  id: Fake\n  built: {time.time()}\n" * 200)
        z.writestr("Robust.Client.dll", os.urandom(64 << 10))
    s = os.path.join(tmp, f"{server}linux-x64.zip")
    with zipfile.ZipFile(s, "w", zipfile.ZIP_DEFLATED) as z:
        z.writestr("Robust.Server", "#!/bin/sh\necho fake\n")
        z.writestr("Content.Server.dll", os.urandom(16 << 10))
    return [(c, os.path.basename(c)), (s, os.path.basename(s))]


class Cdn:
    def __init__(self, a):
        self.base = a.url.rstrip("/")
        self.fork = a.fork
        self.s = requests.Session()
        self.s.headers["Authorization"] = f"Bearer {a.token}"
        self.read = requests.Session()
        if a.user:
            self.read.auth = (a.user, a.password)

    def url(self, path):
        return f"{self.base}/fork/{self.fork}/{path}"

    def meta(self, a):
        m = {"version": a.version, "engineVersion": a.engine}
        for k in ["sourceUrl", "sourceCommitId", "sourceBranchName", "engineSourceUrl", "engineSourceCommitId", "engineSourceBranchName"]:
            v = getattr(a, k)
            if v:
                m[k] = v
        return m

    def multi(self, a, files):
        check(self.s.post(self.url("publish/start"), json=self.meta(a)), "start")
        log(f"started {self.fork}/{a.version}")
        for path, name in files:
            size = os.path.getsize(path)
            t = time.monotonic()
            with open(path, "rb") as f:
                check(
                    self.s.post(
                        self.url("publish/file"),
                        data=f,
                        headers={
                            "Robust-Cdn-Publish-File": name,
                            "Robust-Cdn-Publish-Version": a.version,
                            "Content-Type": "application/octet-stream",
                            "Content-Length": str(size),
                        },
                    ),
                    f"file {name}",
                )
            dt = time.monotonic() - t
            log(f"  uploaded {name} ({mib(size)}, {dt:.1f}s, {mib(size / max(dt, 1e-6))}/s)")
        t = time.monotonic()
        check(self.s.post(self.url("publish/finish"), json={"version": a.version}), "finish")
        log(f"finished in {time.monotonic() - t:.1f}s")

    def one_shot(self, a, archive_url):
        body = self.meta(a) | {"archive": archive_url}
        t = time.monotonic()
        check(self.s.post(self.url("publish"), json=body, timeout=3600), "publish")
        log(f"one-shot publish done in {time.monotonic() - t:.1f}s")

    def builds(self):
        r = self.read.get(self.url("manifest"))
        return r.json().get("builds", {}) if r.ok else {}

    def wait(self, version, timeout):
        t = time.monotonic()
        while time.monotonic() - t < timeout:
            if version in self.builds():
                log(f"version available after {time.monotonic() - t:.1f}s")
                return
            time.sleep(0.25)
        die(f"version {version} not available after {timeout}s")


def serve_archive(files, host, port):
    buf = io.BytesIO()
    with zipfile.ZipFile(buf, "w", zipfile.ZIP_STORED) as z:
        for path, name in files:
            z.write(path, name)
    data = buf.getvalue()

    class H(http.server.BaseHTTPRequestHandler):
        def do_GET(self):
            self.send_response(200)
            self.send_header("Content-Type", "application/zip")
            self.send_header("Content-Length", str(len(data)))
            self.end_headers()
            self.wfile.write(data)

        def log_message(self, *_):
            pass

    srv = http.server.ThreadingHTTPServer(("0.0.0.0", port), H)
    threading.Thread(target=srv.serve_forever, daemon=True).start()
    url = f"http://{host}:{srv.server_address[1]}/artifact.zip"
    log(f"serving {mib(len(data))} archive at {url}")
    return srv, url


def verify(cdn, a, need_build):
    import zstandard

    base = cdn.url(f"version/{a.version}")
    r = check(cdn.read.get(f"{base}/manifest", headers={"Accept-Encoding": "zstd"}, stream=True), "manifest")
    text = r.raw.read(decode_content=False)
    if r.headers.get("Content-Encoding") == "zstd":
        text = zstandard.ZstdDecompressor().stream_reader(io.BytesIO(text)).read()
    mhash = r.headers.get("X-Manifest-Hash", "")
    if hashlib.blake2b(text, digest_size=32).hexdigest().upper() != mhash.upper():
        die("manifest hash header doesn't match manifest body")
    lines = text.decode().splitlines()
    if lines[0] != "Robust Content Manifest 1":
        die(f"unexpected manifest header: {lines[0]!r}")
    entries = [l.split(" ", 1) for l in lines[1:]]
    log(f"manifest ok: {len(entries)} files, hash {mhash}")

    every = list(range(len(entries)))
    for zstd, idx in ((True, every), (False, every), (True, every[::7])):
        body = b"".join(struct.pack("<i", i) for i in idx)
        h = {
            "Content-Type": "application/octet-stream",
            "X-Robust-Download-Protocol": "1",
            "Accept-Encoding": "zstd" if zstd else "identity",
        }
        r = check(cdn.read.post(f"{base}/download", data=body, headers=h, stream=True), "download")
        wire = r.raw.read(decode_content=False)
        data = wire
        if r.headers.get("Content-Encoding") == "zstd":
            data = zstandard.ZstdDecompressor().stream_reader(io.BytesIO(wire), read_across_frames=True).read()
        (flags,) = struct.unpack_from("<i", data, 0)
        pos = 4
        dctx = zstandard.ZstdDecompressor()
        for i in idx:
            want, name = entries[i]
            (size,) = struct.unpack_from("<i", data, pos)
            pos += 4
            clen = 0
            if flags & 1:
                (clen,) = struct.unpack_from("<i", data, pos)
                pos += 4
            blob = data[pos:pos + (clen or size)]
            pos += clen or size
            if clen:
                blob = dctx.decompress(blob, max_output_size=size)
            if hashlib.blake2b(blob, digest_size=32).hexdigest().upper() != want:
                die(f"hash mismatch for {name} (index {i})")
        if pos != len(data):
            die("trailing bytes in download response")
        mode = "stream" if r.headers.get("Content-Encoding") == "zstd" else ("pre" if flags & 1 else "plain")
        log(f"download ok: {len(idx)} files, mode={mode}, {mib(len(wire))} on the wire")

    build = cdn.builds().get(a.version)
    if not build:
        if need_build:
            die("version missing from fork manifest")
        log("no build in the fork manifest, skipping the server zips")
        return
    for platform, srv in build["server"].items():
        z = cdn.read.get(srv["url"])
        check(z, f"server {platform}")
        if hashlib.sha256(z.content).hexdigest().upper() != srv["sha256"]:
            die(f"server {platform}: sha256 mismatch")
        bj = json.loads(zipfile.ZipFile(io.BytesIO(z.content)).read("build.json"))
        if bj["manifest_hash"] != mhash or bj["version"] != a.version or bj["fork_id"] != a.fork:
            die(f"server {platform}: bad build.json {bj}")
        log(f"server {platform}: sha256 ok, build.json ok")


def main():
    p = argparse.ArgumentParser(
        description="publish files to a Robust.Cdn / styx instance",
        epilog="examples:\n"
        "  publish.py --fake --wait --verify\n"
        "  publish.py SS14.Client.zip SS14.Server_linux-x64.zip -v 1.2.3 --wait\n"
        "  publish.py build/client.zip=SS14.Client.zip -v 1.2.3\n"
        "  publish.py --client-dir ./Resources -v dev-1\n"
        "  publish.py --one-shot SS14.Client.zip SS14.Server_linux-x64.zip\n"
        "  publish.py --archive-url https://example.com/artifact.zip -v 1.2.3\n"
        "  publish.py -v 1.2.3 --verify          (only check a version that's there)",
        formatter_class=argparse.RawDescriptionHelpFormatter,
    )
    p.add_argument("files", nargs="*", help="zip files, optionally path=NameOnCdn.zip")
    p.add_argument("-u", "--url", default=os.environ.get("CDN_URL", "http://127.0.0.1:8080"))
    p.add_argument("-f", "--fork", default=os.environ.get("CDN_FORK", "wizards"))
    p.add_argument("-t", "--token", default=os.environ.get("CDN_TOKEN", "token"))
    p.add_argument("-v", "--version", help="default: test-<timestamp>")
    p.add_argument("-e", "--engine", default="0.0.0")
    p.add_argument("--client-dir", help="zip this directory as the client zip")
    p.add_argument("--client-name", default="SS14.Client", help="client zip name without .zip")
    p.add_argument("--server-name", default="SS14.Server_", help="server zip prefix")
    p.add_argument("--fake", action="store_true", help="generate a tiny fake client + server")
    p.add_argument("--one-shot", action="store_true", help="use POST /publish, serving the files from a local http server")
    p.add_argument("--archive-url", help="one-shot publish of an existing artifact url")
    p.add_argument("--serve-host", default=None, help="host the cdn uses to reach this machine (one-shot)")
    p.add_argument("--serve-port", type=int, default=0)
    p.add_argument("--wait", action="store_true", help="wait until the version shows up in the fork manifest")
    p.add_argument("--wait-timeout", type=float, default=600)
    p.add_argument("--verify", action="store_true", help="download everything back and check hashes and build.json (implies --wait)")
    p.add_argument("--user", default=os.environ.get("CDN_USER"), help="basic auth user for private forks")
    p.add_argument("--password", default=os.environ.get("CDN_PASS"))
    for k in ["sourceUrl", "sourceCommitId", "sourceBranchName", "engineSourceUrl", "engineSourceCommitId", "engineSourceBranchName"]:
        p.add_argument(f"--{k}", dest=k)
    a = p.parse_args()

    cdn = Cdn(a)
    if a.verify and a.version and not (a.files or a.fake or a.client_dir or a.archive_url):
        verify(cdn, a, need_build=False)
        print(a.version)
        return
    a.version = a.version or time.strftime("test-%Y%m%d-%H%M%S")

    with tempfile.TemporaryDirectory() as tmp:
        files = parse_files(a.files)
        if a.fake:
            files += fake_files(tmp, a.client_name, a.server_name)
        if a.client_dir:
            path = os.path.join(tmp, f"{a.client_name}.zip")
            zip_dir(a.client_dir, path)
            files.append((path, f"{a.client_name}.zip"))
        if not files and not a.archive_url:
            die("nothing to publish: pass files, --client-dir, --fake or --archive-url")
        if files and not any(n == f"{a.client_name}.zip" for _, n in files):
            log(f"warning: no {a.client_name}.zip among files, the cdn will reject the publish")

        t = time.monotonic()
        if a.archive_url:
            cdn.one_shot(a, a.archive_url)
        elif a.one_shot:
            cdn_host = urllib.parse.urlparse(a.url).hostname
            local = cdn_host in ("localhost", "127.0.0.1", "::1")
            host = a.serve_host or ("127.0.0.1" if local else socket.gethostbyname(socket.gethostname()))
            srv, url = serve_archive(files, host, a.serve_port)
            try:
                cdn.one_shot(a, url)
            finally:
                srv.shutdown()
        else:
            cdn.multi(a, files)

        if a.wait or a.verify:
            cdn.wait(a.version, a.wait_timeout)
            log(f"publish → available: {time.monotonic() - t:.1f}s")
        if a.verify:
            verify(cdn, a, need_build=True)
    print(a.version)


if __name__ == "__main__":
    main()
