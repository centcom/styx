use std::{
    fs::File,
    io::{self, Write},
    ops::Range,
    os::unix::fs::FileExt,
    sync::Arc,
};

use async_stream::try_stream;
use bytes::{BufMut, Bytes, BytesMut};
use futures::Stream;

use crate::blob::{BlobStore, Compression, Hash, Variant};

pub const FLAG_PRE_COMPRESSED: i32 = 1;
const BATCH_BYTES: u64 = 1 << 20;
const BATCH_FILES: usize = 1024;
const PACK_BATCH_BYTES: u64 = 4 << 20;
const ZERO_COPY_MIN: usize = 32 << 10;
const CHUNK: usize = 256 << 10;

type Encoder = zstd::stream::write::Encoder<'static, Vec<u8>>;

#[derive(Debug, Clone, Copy)]
pub struct EntryMeta {
    pub hash: Hash,
    pub size: u32,
    pub compression: Compression,
    pub stored_size: u32,
    pub variant: Variant,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    PreCompressed,
    Plain,
    Stream(i32),
}

impl Mode {
    pub fn label(self) -> &'static str {
        match self {
            Mode::PreCompressed => "pre",
            Mode::Plain => "plain",
            Mode::Stream(_) => "stream",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PackChunk {
    pub first: u32,
    pub count: u32,
    pub offset: u64,
    pub len: u32,
}

pub struct Pack {
    pub file: File,
    pub chunks: Vec<PackChunk>,
}

impl Pack {
    pub fn encode_index(chunks: &[PackChunk]) -> Vec<u8> {
        let mut out = Vec::with_capacity(chunks.len() * 20);
        for c in chunks {
            out.extend_from_slice(&c.first.to_le_bytes());
            out.extend_from_slice(&c.count.to_le_bytes());
            out.extend_from_slice(&c.offset.to_le_bytes());
            out.extend_from_slice(&c.len.to_le_bytes());
        }
        out
    }

    pub fn decode_index(b: &[u8]) -> Option<Vec<PackChunk>> {
        if !b.len().is_multiple_of(20) {
            return None;
        }
        Some(
            b.as_chunks::<20>()
                .0
                .iter()
                .map(|c| PackChunk {
                    first: u32::from_le_bytes(c[0..4].try_into().unwrap()),
                    count: u32::from_le_bytes(c[4..8].try_into().unwrap()),
                    offset: u64::from_le_bytes(c[8..16].try_into().unwrap()),
                    len: u32::from_le_bytes(c[16..20].try_into().unwrap()),
                })
                .collect(),
        )
    }

    fn chunk_of(&self, idx: u32) -> Option<usize> {
        let i = self.chunks.partition_point(|c| c.first + c.count <= idx);
        self.chunks.get(i).filter(|c| c.first <= idx).map(|_| i)
    }

    fn read(&self, c: &PackChunk) -> io::Result<Bytes> {
        let mut buf = vec![0u8; c.len as usize];
        self.file.read_exact_at(&mut buf, c.offset)?;
        Ok(Bytes::from(buf))
    }
}

pub fn content_length(mode: Mode, entries: &[EntryMeta], requested: &[u32]) -> Option<u64> {
    let per = |e: &EntryMeta| match mode {
        Mode::PreCompressed => 8 + e.stored_size as u64,
        Mode::Plain => 4 + e.size as u64,
        Mode::Stream(_) => 0,
    };
    match mode {
        Mode::Stream(_) => None,
        _ => Some(
            4 + requested
                .iter()
                .map(|&i| per(&entries[i as usize]))
                .sum::<u64>(),
        ),
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Seg {
    Live(Range<usize>),
    Pack(Range<usize>),
}

fn live_batches(entries: &[EntryMeta], requested: &[u32], range: Range<usize>, out: &mut Vec<Seg>) {
    let (mut start, mut bytes) = (range.start, 0u64);
    for i in range.clone() {
        bytes += entries[requested[i] as usize].stored_size as u64;
        if bytes >= BATCH_BYTES || i + 1 - start >= BATCH_FILES {
            out.push(Seg::Live(start..i + 1));
            start = i + 1;
            bytes = 0;
        }
    }
    if start < range.end {
        out.push(Seg::Live(start..range.end));
    }
}

fn plan(entries: &[EntryMeta], requested: &[u32], pack: Option<&Pack>) -> Vec<Seg> {
    let mut out = Vec::new();
    let Some(pack) = pack else {
        live_batches(entries, requested, 0..requested.len(), &mut out);
        return out;
    };
    let (mut p, mut live_start) = (0, 0);
    let mut pack_bytes = 0u64;
    while p < requested.len() {
        let idx = requested[p];
        let hit = pack.chunk_of(idx).filter(|&ci| {
            let c = &pack.chunks[ci];
            let n = c.count as usize;
            c.first == idx
                && p + n <= requested.len()
                && requested[p..p + n]
                    .iter()
                    .enumerate()
                    .all(|(k, &r)| r == idx + k as u32)
        });
        let Some(ci) = hit else {
            p += 1;
            continue;
        };
        if live_start < p {
            live_batches(entries, requested, live_start..p, &mut out);
        }
        let len = pack.chunks[ci].len as u64;
        match out.last_mut() {
            Some(Seg::Pack(r)) if r.end == ci && pack_bytes + len <= PACK_BATCH_BYTES => {
                r.end = ci + 1;
                pack_bytes += len;
            }
            _ => {
                out.push(Seg::Pack(ci..ci + 1));
                pack_bytes = len;
            }
        }
        p += pack.chunks[ci].count as usize;
        live_start = p;
    }
    if live_start < requested.len() {
        live_batches(entries, requested, live_start..requested.len(), &mut out);
    }
    out
}

fn bad_size() -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, "blob size mismatch")
}

pub struct Worker {
    mode: Mode,
    enc: Option<Encoder>,
    dec: Option<zstd::bulk::Decompressor<'static>>,
    scratch: Vec<u8>,
}

impl Worker {
    pub fn new(mode: Mode) -> Self {
        Self {
            mode,
            enc: None,
            dec: None,
            scratch: Vec::new(),
        }
    }

    fn enc(&mut self) -> io::Result<&mut Encoder> {
        if self.enc.is_none() {
            let Mode::Stream(level) = self.mode else {
                unreachable!()
            };
            self.enc = Some(Encoder::new(Vec::with_capacity(CHUNK), level)?);
        }
        Ok(self.enc.as_mut().unwrap())
    }

    fn end_frame(&mut self) -> io::Result<Option<Bytes>> {
        match self.enc.take() {
            Some(enc) => Ok(Some(Bytes::from(enc.finish()?)).filter(|b| !b.is_empty())),
            None => Ok(None),
        }
    }

    pub fn stream_header(&mut self) -> io::Result<Option<Bytes>> {
        let flags = match self.mode {
            Mode::PreCompressed => FLAG_PRE_COMPRESSED,
            _ => 0,
        };
        if let Mode::Stream(_) = self.mode {
            self.enc()?.write_all(&flags.to_le_bytes())?;
            return Ok(None);
        }
        Ok(Some(Bytes::copy_from_slice(&flags.to_le_bytes())))
    }

    fn decompress(&mut self, data: &[u8], size: u32) -> io::Result<()> {
        if self.dec.is_none() {
            self.dec = Some(zstd::bulk::Decompressor::new()?);
        }
        self.scratch.clear();
        self.scratch.reserve(size as usize);
        let n = self
            .dec
            .as_mut()
            .unwrap()
            .decompress_to_buffer(data, &mut self.scratch)?;
        if n != size as usize {
            return Err(bad_size());
        }
        Ok(())
    }

    pub fn process(
        &mut self,
        store: &BlobStore,
        entries: &[EntryMeta],
        requested: &[u32],
    ) -> io::Result<Vec<Bytes>> {
        let mut out = Vec::new();
        let mut cur = BytesMut::with_capacity(CHUNK);
        for &idx in requested {
            let e = &entries[idx as usize];
            let data = store.read(&e.hash, e.variant)?;
            if data.len() != e.stored_size as usize {
                return Err(bad_size());
            }
            let zstd = e.compression == Compression::Zstd;
            match self.mode {
                Mode::PreCompressed => {
                    cur.put_i32_le(e.size as i32);
                    cur.put_i32_le(if zstd { data.len() as i32 } else { 0 });
                    if data.len() >= ZERO_COPY_MIN {
                        out.push(cur.split().freeze());
                        out.push(data);
                    } else {
                        cur.extend_from_slice(&data);
                    }
                }
                Mode::Plain => {
                    cur.put_i32_le(e.size as i32);
                    if zstd {
                        self.decompress(&data, e.size)?;
                        cur.extend_from_slice(&self.scratch);
                    } else if data.len() >= ZERO_COPY_MIN {
                        out.push(cur.split().freeze());
                        out.push(data);
                    } else {
                        cur.extend_from_slice(&data);
                    }
                }
                Mode::Stream(_) => {
                    if zstd {
                        self.decompress(&data, e.size)?;
                    }
                    let scratch = std::mem::take(&mut self.scratch);
                    let enc = self.enc()?;
                    enc.write_all(&(e.size as i32).to_le_bytes())?;
                    enc.write_all(if zstd { &scratch } else { &data })?;
                    self.scratch = scratch;
                }
            }
            if cur.len() >= CHUNK {
                out.push(cur.split().freeze());
            }
        }
        if let Some(enc) = &mut self.enc {
            let buf = enc.get_mut();
            if !buf.is_empty() {
                out.push(Bytes::from(std::mem::replace(
                    buf,
                    Vec::with_capacity(CHUNK),
                )));
            }
        }
        if !cur.is_empty() {
            out.push(cur.freeze());
        }
        out.retain(|b| !b.is_empty());
        Ok(out)
    }

    fn process_pack(&mut self, pack: &Pack, chunks: Range<usize>) -> io::Result<Vec<Bytes>> {
        let mut out: Vec<Bytes> = self.end_frame()?.into_iter().collect();
        for c in &pack.chunks[chunks] {
            out.push(pack.read(c)?);
        }
        metrics::counter!("styx_download_pack_bytes_total")
            .increment(out.iter().map(|b| b.len() as u64).sum());
        Ok(out)
    }

    pub fn finish(mut self) -> io::Result<Option<Bytes>> {
        self.end_frame()
    }
}

enum Pending {
    Task(tokio::task::JoinHandle<io::Result<(Worker, Vec<Bytes>)>>),
    Ready(Box<Worker>, Vec<Bytes>),
}

pub fn stream(
    store: Arc<BlobStore>,
    entries: Arc<[EntryMeta]>,
    requested: Arc<[u32]>,
    mode: Mode,
    pack: Option<Arc<Pack>>,
) -> impl Stream<Item = io::Result<Bytes>> + Send + 'static {
    try_stream! {
        let pack = pack.filter(|_| matches!(mode, Mode::Stream(_)));
        let segs = plan(&entries, &requested, pack.as_deref());
        let mut worker = Some(Worker::new(mode));
        if let Some(h) = worker.as_mut().unwrap().stream_header()? {
            yield h;
        }
        let mut pending: Option<Pending> = None;
        for b in 0..=segs.len() {
            let ready = match pending.take() {
                Some(Pending::Task(h)) => {
                    let (w, out) = h.await.map_err(io::Error::other)??;
                    worker = Some(w);
                    Some(out)
                }
                Some(Pending::Ready(w, out)) => {
                    worker = Some(*w);
                    Some(out)
                }
                None => None,
            };
            if let Some(seg) = segs.get(b).cloned() {
                let mut w = worker.take().unwrap();
                pending = Some(match seg {
                    Seg::Live(range) => {
                        let inline = mode == Mode::PreCompressed
                            && requested[range.clone()].iter().all(|&i| {
                                let e = &entries[i as usize];
                                store.cached(&e.hash, e.variant).is_some()
                            });
                        if inline {
                            let out = w.process(&store, &entries, &requested[range])?;
                            Pending::Ready(Box::new(w), out)
                        } else {
                            let (store, entries, requested) =
                                (store.clone(), entries.clone(), requested.clone());
                            Pending::Task(tokio::task::spawn_blocking(move || {
                                let out = w.process(&store, &entries, &requested[range])?;
                                Ok((w, out))
                            }))
                        }
                    }
                    Seg::Pack(chunks) => {
                        let pack = pack.clone().unwrap();
                        Pending::Task(tokio::task::spawn_blocking(move || {
                            let out = w.process_pack(&pack, chunks)?;
                            Ok((w, out))
                        }))
                    }
                });
            }
            for chunk in ready.into_iter().flatten() {
                yield chunk;
            }
        }
        if let Some(tail) = worker.take().unwrap().finish()? {
            yield tail;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entries(n: usize) -> Vec<EntryMeta> {
        (0..n)
            .map(|_| EntryMeta {
                hash: [0; 32],
                size: 10,
                compression: Compression::None,
                stored_size: 10,
                variant: 0,
            })
            .collect()
    }

    fn pack(chunks: &[(u32, u32)]) -> Pack {
        Pack {
            file: File::open("/dev/null").unwrap(),
            chunks: chunks
                .iter()
                .map(|&(first, count)| PackChunk {
                    first,
                    count,
                    offset: 0,
                    len: 100,
                })
                .collect(),
        }
    }

    #[test]
    fn plan_uses_whole_chunks_only() {
        let e = entries(10);
        let p = pack(&[(0, 3), (3, 3), (6, 4)]);
        assert_eq!(
            plan(&e, &[0, 1, 2, 3, 4, 5, 6, 7, 8, 9], Some(&p)),
            vec![Seg::Pack(0..3)]
        );
        assert_eq!(
            plan(&e, &[0, 1, 2, 4, 5, 6, 7, 8, 9], Some(&p)),
            vec![Seg::Pack(0..1), Seg::Live(3..5), Seg::Pack(2..3)]
        );
        assert_eq!(
            plan(&e, &[9, 0, 1, 2], Some(&p)),
            vec![Seg::Live(0..1), Seg::Pack(0..1)]
        );
        assert_eq!(plan(&e, &[1, 2], Some(&p)), vec![Seg::Live(0..2)]);
    }
}
