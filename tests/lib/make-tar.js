'use strict'
// Test helper: writes a gzip-compressed tar archive with exactly the entries
// given, also those that tar itself refuses to create (absolute paths, ..,
// devices without root). Usage:
//
//   node tests/lib/make-tar.js 'JSON' > archive.tar.gz
//
// JSON: an array of entries {name, type, content, link, header}. type is
// file (default), dir, symlink, hardlink, fifo, chardev or blockdev; header
// is ustar (default; names over 100 bytes get a GNU long name entry first)
// or pax (the name in a pax path record).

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
  octal(124, 12, fields.size)
  octal(136, 12, 1764400000)
  header.fill(32, 148, 156)
  put(156, 1, fields.flag)
  put(157, 100, fields.link || '')
  put(257, 8, 'ustar  \0')
  put(265, 32, 'root')
  put(297, 32, 'root')
  let sum = 0
  for (const byte of header) sum += byte
  put(148, 8, sum.toString(8).padStart(6, '0') + '\0 ')
  return header
}

function padded (data) {
  const rest = data.length % 512
  return rest === 0 ? data : Buffer.concat([data, Buffer.alloc(512 - rest)])
}

const FLAGS = { file: '0', dir: '5', symlink: '2', hardlink: '1', fifo: '6', chardev: '3', blockdev: '4' }
const parts = []
for (const entry of JSON.parse(process.argv[2])) {
  const type = entry.type || 'file'
  const content = Buffer.from(type === 'file' ? (entry.content || '') : '', 'utf8')
  const name = Buffer.from(entry.name, 'utf8')
  let shortName = entry.name
  if ((entry.header || 'ustar') === 'pax') {
    const record = (text) => {
      // "LENGTH text\n", LENGTH counting itself.
      let length = text.length + 3
      while (String(length).length + 1 + Buffer.byteLength(text) + 1 !== length) length++
      return `${length} ${text}\n`
    }
    const data = Buffer.from(record(`path=${entry.name}`), 'utf8')
    parts.push(block({ name: 'PaxHeaders/entry', mode: 0o644, size: data.length, flag: 'x' }), padded(data))
    shortName = 'pax-placeholder'
  } else if (name.length > 100) {
    const data = Buffer.concat([name, Buffer.alloc(1)])
    parts.push(block({ name: '././@LongLink', mode: 0o644, size: data.length, flag: 'L' }), padded(data))
    shortName = entry.name.slice(0, 99)
  }
  parts.push(block({
    name: shortName,
    mode: type === 'dir' ? 0o755 : 0o644,
    size: content.length,
    flag: FLAGS[type],
    link: entry.link
  }))
  if (content.length > 0) parts.push(padded(content))
}
parts.push(Buffer.alloc(1024))
process.stdout.write(zlib.gzipSync(Buffer.concat(parts)))
