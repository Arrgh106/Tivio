'use strict'
// Test helper: writes a gzip-compressed tar archive with exactly the entries
// given, also those that tar itself refuses to create (absolute paths, ..,
// devices without root, odd header layouts). Usage:
//
//   node tests/lib/make-tar.js 'JSON' > archive.tar.gz
//
// JSON: an array of entries. A member: {name, type, content, link, header,
// magic, prefix, size256, mode}. type is file (default), dir, symlink, hardlink,
// fifo, chardev or blockdev; header is ustar (default; names over 100 bytes
// get a GNU long name entry first) or pax (the name in a pax path record);
// magic is gnu (default, "ustar  \0") or posix ("ustar\0" "00"); prefix fills
// the ustar prefix field; size256 writes the size in base-256; mode is the
// mode as a number (default 0755 for directories, 0644 otherwise).
// Raw entries, written as they are: {raw: "zero"} (one zero block),
// {raw: "pax", records: {KEY: VALUE}} (a pax header for the next member),
// {raw: "longname", name} (a GNU long name for the next member), {raw:
// "data", content} (bytes after the end, padded to a block).

const zlib = require('zlib')

function block (fields) {
  const header = Buffer.alloc(512)
  const put = (offset, length, value) => {
    const buffer = Buffer.from(value, 'utf8')
    buffer.copy(header, offset, 0, Math.min(length, buffer.length))
  }
  const octal = (offset, length, value) => put(offset, length, value.toString(8).padStart(length - 1, '0') + '\0')
  put(0, 100, fields.name)
  octal(100, 8, fields.mode)
  octal(108, 8, 0)
  octal(116, 8, 0)
  if (fields.size256) {
    // base-256: 0x80, then the size big-endian in the other 11 bytes.
    header[124] = 0x80
    let size = fields.size
    for (let index = 135; index > 124; index--) {
      header[index] = size % 256
      size = Math.floor(size / 256)
    }
  } else {
    octal(124, 12, fields.size)
  }
  octal(136, 12, 1764400000)
  header.fill(32, 148, 156)
  put(156, 1, fields.flag)
  put(157, 100, fields.link || '')
  if (fields.magic === 'posix') {
    put(257, 6, 'ustar\0')
    put(263, 2, '00')
  } else {
    put(257, 8, 'ustar  \0')
  }
  put(265, 32, 'root')
  put(297, 32, 'root')
  if (fields.prefix) put(345, 155, fields.prefix)
  let sum = 0
  for (const byte of header) sum += byte
  put(148, 8, sum.toString(8).padStart(6, '0') + '\0 ')
  return header
}

function padded (data) {
  const rest = data.length % 512
  return rest === 0 ? data : Buffer.concat([data, Buffer.alloc(512 - rest)])
}

// "LENGTH key=value\n", LENGTH counting itself.
function paxRecord (text) {
  let length = Buffer.byteLength(text) + 3
  while (String(length).length + 1 + Buffer.byteLength(text) + 1 !== length) length++
  return `${length} ${text}\n`
}

function paxHeader (records) {
  const data = Buffer.from(Object.entries(records).map(([key, value]) => paxRecord(`${key}=${value}`)).join(''), 'utf8')
  return [block({ name: 'PaxHeaders/entry', mode: 0o644, size: data.length, flag: 'x' }), padded(data)]
}

function longName (name) {
  const data = Buffer.concat([Buffer.from(name, 'utf8'), Buffer.alloc(1)])
  return [block({ name: '././@LongLink', mode: 0o644, size: data.length, flag: 'L' }), padded(data)]
}

const FLAGS = { file: '0', dir: '5', symlink: '2', hardlink: '1', fifo: '6', chardev: '3', blockdev: '4' }
const parts = []
for (const entry of JSON.parse(process.argv[2])) {
  if (entry.raw === 'zero') {
    parts.push(Buffer.alloc(512))
    continue
  }
  if (entry.raw === 'pax') {
    parts.push(...paxHeader(entry.records))
    continue
  }
  if (entry.raw === 'longname') {
    parts.push(...longName(entry.name))
    continue
  }
  if (entry.raw === 'data') {
    parts.push(padded(Buffer.from(entry.content, 'utf8')))
    continue
  }
  const type = entry.type || 'file'
  const content = Buffer.from(type === 'file' ? (entry.content || '') : '', 'utf8')
  const name = Buffer.from(entry.name, 'utf8')
  let shortName = entry.name
  if ((entry.header || 'ustar') === 'pax') {
    parts.push(...paxHeader({ path: entry.name }))
    shortName = 'pax-placeholder'
  } else if (name.length > 100) {
    parts.push(...longName(entry.name))
    shortName = entry.name.slice(0, 99)
  }
  parts.push(block({
    name: shortName,
    mode: entry.mode !== undefined ? entry.mode : (type === 'dir' ? 0o755 : 0o644),
    size: content.length,
    flag: FLAGS[type],
    link: entry.link,
    magic: entry.magic,
    prefix: entry.prefix,
    size256: entry.size256
  }))
  if (content.length > 0) parts.push(padded(content))
}
parts.push(Buffer.alloc(1024))
process.stdout.write(zlib.gzipSync(Buffer.concat(parts)))
