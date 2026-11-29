'use strict'
// Extended attributes of the Storage files (file backend), for backup and
// restore (aio/lib/backup.sh). Storage keeps the metadata of every object
// in user.* attributes of its file (user.supabase.content-type,
// user.supabase.cache-control, user.supabase.content-encoding,
// user.supabase.etag); a GET of a file without them answers with Storage's
// fallbacks application/octet-stream and no-cache (Storage 1.60 and older:
// HTTP 500, ENODATA). The busybox tar of the Storage images
// does not keep them, so a backup carries them in storage-xattrs.jsonl.
//
// Runs with the Node binary of the Storage image and Tivio's own fs-xattr
// (NODE_PATH: /usr/local/lib/tivio-aio/node_modules, never the Storage
// service's node_modules), as the user that owns the Storage files:
//
//   node storage-xattrs.js dump DIR     the user.* attributes of every regular
//                                       file below DIR, to stdout
//   node storage-xattrs.js archive      stdin: the Storage archive of a
//                                       backup (storage.tar.gz). Reads the
//                                       tar headers itself (names exactly,
//                                       also with line breaks) and fails
//                                       unless every entry is a regular file
//                                       or a directory below the archive's
//                                       root (no links, devices, FIFOs,
//                                       absolute paths or .. components).
//   node storage-xattrs.js check        stdin: such a dump from a backup;
//                                       fd 3: the backup's Storage archive.
//                                       The archive checks above, then every
//                                       line of the dump (format, paths,
//                                       names, values, sizes) and that each
//                                       path is a regular file of the
//                                       archive. Changes nothing: run it
//                                       before the restore changes data.
//   node storage-xattrs.js apply DIR    set the attributes of a dump (stdin)
//                                       on the files below DIR (the same
//                                       checks again, defensively)
//   node storage-xattrs.js repair DIR   stdin: one JSON object per line
//                                       {bucket, name, version, mimetype,
//                                       cacheControl} from storage.objects;
//                                       sets content-type and cache-control
//                                       where the object's file lacks them
//
// Symbolic links are never followed: only regular files reached through
// real directories below DIR are read or changed.

const fs = require('fs')
const path = require('path')
const zlib = require('zlib')

const HEADER = { format: 'tivio-storage-xattrs', version: 1 }
const CONTENT_TYPE = 'user.supabase.content-type'
const CACHE_CONTROL = 'user.supabase.cache-control'
const MAX_VALUE = 65536
const MAX_LINE = 1024 * 1024
const MAX_ATTRIBUTES = 32
const MAX_PATH = 4096
const MAX_HEADER_VALUE = 1024
const NAME_PATTERN = /^user\.[\x21-\x7e]{1,250}$/
const BASE64_PATTERN = /^(?:[A-Za-z0-9+/]{4})*(?:[A-Za-z0-9+/]{2}==|[A-Za-z0-9+/]{3}=)?$/
const HEADER_VALUE_PATTERN = /^[\x20-\x7e]+$/
// Storage's file layout below its root (storage-api file backend, key
// "TENANT_ID/BUCKET/NAME" in the global bucket directory, the version as the
// last path component): GLOBAL_S3_BUCKET/TENANT_ID/BUCKET/NAME/VERSION.
const LAYOUT_PREFIX = 2

function fail (message) {
  process.stderr.write(`storage-xattrs: ${message}\n`)
  process.exit(1)
}

function warn (message) {
  process.stderr.write(`storage-xattrs: warning: ${message}\n`)
}

const [command, rootArgument] = process.argv.slice(2)
// archive and check read only their inputs (a directory argument is ignored).
const WITHOUT_ROOT = ['archive', 'check']
if (!['dump', 'archive', 'check', 'apply', 'repair'].includes(command) || (!WITHOUT_ROOT.includes(command) && !rootArgument)) {
  fail('usage: storage-xattrs.js dump|apply|repair DIR, archive (stdin: storage.tar.gz), or check (stdin: dump, fd 3: storage.tar.gz)')
}
let root = null
if (!WITHOUT_ROOT.includes(command)) {
  try {
    root = fs.realpathSync(rootArgument)
    if (!fs.lstatSync(root).isDirectory()) fail(`not a directory: ${rootArgument}`)
  } catch (error) {
    fail(`cannot open ${rootArgument}: ${error.message}`)
  }
}
const xattr = WITHOUT_ROOT.includes(command) ? null : require('fs-xattr')

// Every regular file below root, as a path relative to it ('/' separated).
// Dirent types come from lstat: links are neither files nor directories.
function regularFiles () {
  const files = []
  const pending = ['']
  while (pending.length > 0) {
    const relative = pending.pop()
    const entries = fs.readdirSync(path.join(root, relative), { withFileTypes: true })
    for (const entry of entries) {
      const entryPath = relative === '' ? entry.name : `${relative}/${entry.name}`
      if (entry.isDirectory()) pending.push(entryPath)
      else if (entry.isFile()) files.push(entryPath)
    }
  }
  return files
}

// A relative path without empty, '.' or '..' components or NUL.
function validRelative (relative) {
  if (typeof relative !== 'string' || relative === '' || relative.length > MAX_PATH || relative.includes('\0')) return false
  return !relative.split('/').some((part) => part === '' || part === '.' || part === '..')
}

// The absolute path of a regular file at relative, which must not leave root
// or pass through a link; null when there is no such file.
function safeFile (relative) {
  if (!validRelative(relative)) return null
  const parts = relative.split('/')
  let current = root
  for (let index = 0; index < parts.length; index++) {
    current = path.join(current, parts[index])
    let stat
    try {
      stat = fs.lstatSync(current)
    } catch {
      return null
    }
    const last = index === parts.length - 1
    if (last ? !stat.isFile() : !stat.isDirectory()) return null
  }
  return current
}

function userAttributes (file) {
  return xattr.listSync(file).filter((name) => name.startsWith('user.'))
}

// readLines(stream, what, handle): every line of stream (at most MAX_LINE
// bytes) to handle(text, number); empty lines are skipped.
function readLines (stream, what, handle) {
  return new Promise((resolve, reject) => {
    let pending = Buffer.alloc(0)
    let number = 0
    const tooLong = () => fail(`line ${number + 1} of ${what} is longer than ${MAX_LINE} bytes`)
    const emit = (buffer) => {
      number++
      const text = buffer.toString('utf8').replace(/\r$/, '')
      if (text.trim() !== '') handle(text, number)
    }
    stream.on('data', (chunk) => {
      let data = pending.length > 0 ? Buffer.concat([pending, chunk]) : chunk
      let newline
      while ((newline = data.indexOf(10)) !== -1) {
        if (newline > MAX_LINE) tooLong()
        emit(data.subarray(0, newline))
        data = data.subarray(newline + 1)
      }
      if (data.length > MAX_LINE) tooLong()
      pending = Buffer.from(data)
    })
    stream.on('end', () => {
      if (pending.length > 0) emit(pending)
      resolve(number)
    })
    stream.on('error', reject)
  })
}

function parseJson (text, number, what) {
  try {
    return JSON.parse(text)
  } catch {
    fail(`line ${number} of ${what} is not JSON`)
  }
}

function isPlainObject (value) {
  return value !== null && typeof value === 'object' && !Array.isArray(value)
}

// readDump(handle): a dump from stdin, every line checked; handle(path,
// [[name, Buffer]], number) for each entry. Fails on the first invalid line.
async function readDump (handle) {
  const what = 'the Storage metadata of the backup'
  let header = false
  let count = 0
  const seen = new Set()
  await readLines(process.stdin, what, (text, number) => {
    const entry = parseJson(text, number, what)
    if (!header) {
      if (!isPlainObject(entry) || entry.format !== HEADER.format || entry.version !== HEADER.version ||
          Object.keys(entry).length !== 2) {
        fail(`${what} has an unknown format`)
      }
      header = true
      return
    }
    if (!isPlainObject(entry) || Object.keys(entry).sort().join(',') !== 'path,xattrs' || !isPlainObject(entry.xattrs)) {
      fail(`line ${number} of ${what} is invalid`)
    }
    if (!validRelative(entry.path)) fail(`line ${number} of ${what} has an invalid path`)
    if (seen.has(entry.path)) fail(`line ${number} of ${what} names a file twice`)
    seen.add(entry.path)
    const attributes = Object.entries(entry.xattrs)
    if (attributes.length === 0 || attributes.length > MAX_ATTRIBUTES) {
      fail(`line ${number} of ${what} has ${attributes.length} attributes (1 to ${MAX_ATTRIBUTES} allowed)`)
    }
    const decoded = []
    for (const [name, encoded] of attributes) {
      if (!NAME_PATTERN.test(name) || typeof encoded !== 'string' || !BASE64_PATTERN.test(encoded)) {
        fail(`line ${number} of ${what} has an invalid attribute`)
      }
      const value = Buffer.from(encoded, 'base64')
      if (value.length > MAX_VALUE) fail(`line ${number} of ${what} has an oversized attribute`)
      decoded.push([name, value])
    }
    handle(entry.path, decoded, number)
    count++
  })
  if (!header) fail(`${what} is empty`)
  return count
}

function dump () {
  const out = [JSON.stringify(HEADER)]
  let count = 0
  for (const relative of regularFiles()) {
    const file = path.join(root, relative)
    const names = userAttributes(file)
    if (names.length === 0) continue
    if (names.length > MAX_ATTRIBUTES) fail(`${relative} has more than ${MAX_ATTRIBUTES} attributes`)
    const attributes = {}
    for (const name of names.sort()) attributes[name] = xattr.getSync(file, name).toString('base64')
    out.push(JSON.stringify({ path: relative, xattrs: attributes }))
    count++
  }
  process.stdout.write(out.join('\n') + '\n')
  process.stderr.write(`OK  Storage metadata of ${count} files saved\n`)
}

// readArchive(stream): the entries of a gzip-compressed tar archive, read
// from its headers (ustar with prefix, GNU long names, pax path records:
// what busybox and GNU tar write and read), so that names with line breaks
// come out exactly. Fails on the first entry that is not a regular file or a
// directory, on absolute paths, on .. components and on a damaged or
// truncated archive. Where busybox and GNU tar would read a header
// differently, it fails too instead of guessing: a member with both a GNU
// long name and a pax path (busybox takes the later one, GNU tar the pax
// path), two long names or pax paths for one member, a pax size or sparse
// record (GNU tar uses it, busybox does not), a prefix field in an old-GNU
// header (busybox uses it, GNU tar does not), and any non-zero byte after
// the first zero block (busybox reads on after a single one). Resolves to
// the set of regular files, as paths relative to the archive's root
// (without "./"). The tar listing checks of backup.sh stay required beside
// it: they are tar's own reading of the archive.
function readArchive (stream) {
  const what = 'the Storage archive of the backup'
  return new Promise((resolve, reject) => {
    const files = new Set()
    let pending = Buffer.alloc(0)
    // After a header: `remaining` data bytes of the entry, then `padding`
    // bytes up to the next 512-byte block. The data of a GNU long name ('L')
    // or a pax header ('x') is collected, any other is skipped.
    let remaining = 0
    let padding = 0
    let collect = null
    let collected = []
    let longName = null
    let paxPath = null
    let ended = false
    const number = (block, offset, length) => {
      if (block[offset] & 0x80) {
        // base-256 (GNU tar, sizes of 8 GiB and more): the first byte's
        // 0x80 marks it, its 0x40 bit is the sign (refused), the rest of
        // its bits belong to the number.
        if (block[offset] & 0x40) fail(`${what} has a negative size`)
        let value = block[offset] & 0x3f
        for (let index = offset + 1; index < offset + length; index++) value = value * 256 + block[index]
        if (!Number.isSafeInteger(value)) fail(`${what} has an entry that is too large`)
        return value
      }
      const text = block.subarray(offset, offset + length).toString('latin1').replace(/[\0 ]+$/, '').replace(/^ +/, '')
      if (text === '') return 0
      if (!/^[0-7]+$/.test(text)) fail(`${what} has a damaged header`)
      return parseInt(text, 8)
    }
    const cstring = (block, offset, length) => {
      const field = block.subarray(offset, offset + length)
      const end = field.indexOf(0)
      return (end === -1 ? field : field.subarray(0, end)).toString('utf8')
    }
    const entry = (name, type) => {
      const shown = JSON.stringify(name)
      if (name === '' || name.includes('\0')) fail(`${what} has an entry without a usable name`)
      if (name.startsWith('/')) fail(`${what} has an absolute path: ${shown}`)
      const parts = name.split('/')
      if (parts.includes('..')) fail(`${what} has a path with "..": ${shown}`)
      const relative = parts.filter((part) => part !== '' && part !== '.').join('/')
      if (type === 'file') {
        if (relative === '') fail(`${what} has a file without a name`)
        files.add(relative)
      } else if (type !== 'directory') {
        fail(`${what} holds something other than plain files and directories (${type}): ${shown}`)
      }
    }
    const finishCollect = () => {
      const data = Buffer.concat(collected)
      if (collect === 'L') {
        if (longName !== null) fail(`${what} has two long names for one entry`)
        const end = data.indexOf(0)
        longName = (end === -1 ? data : data.subarray(0, end)).toString('utf8')
      } else {
        // pax records: "LENGTH key=value\n"
        let offset = 0
        while (offset < data.length) {
          const space = data.indexOf(32, offset)
          if (space === -1) fail(`${what} has a damaged pax header`)
          const length = parseInt(data.subarray(offset, space).toString('latin1'), 10)
          if (!Number.isSafeInteger(length) || length <= space - offset || offset + length > data.length) fail(`${what} has a damaged pax header`)
          const record = data.subarray(space + 1, offset + length - 1).toString('utf8')
          const equals = record.indexOf('=')
          if (equals === -1) fail(`${what} has a damaged pax header`)
          const key = record.slice(0, equals)
          if (key === 'path') {
            if (paxPath !== null) fail(`${what} has two pax paths for one entry`)
            paxPath = record.slice(equals + 1)
          } else if (key === 'size' || key.startsWith('GNU.sparse.')) {
            fail(`${what} has a pax ${key} record, which tar implementations read differently`)
          }
          offset += length
        }
      }
      collect = null
      collected = []
    }
    const header = (block) => {
      if (block.every((byte) => byte === 0)) {
        ended = true
        return
      }
      let sum = 0
      for (let index = 0; index < 512; index++) sum += index >= 148 && index < 156 ? 32 : block[index]
      if (number(block, 148, 8) !== sum) fail(`${what} has a damaged header (checksum)`)
      const size = number(block, 124, 12)
      const flag = String.fromCharCode(block[156])
      remaining = size
      padding = (512 - (size % 512)) % 512
      if (flag === 'L' || flag === 'x') {
        if (size > MAX_LINE) fail(`${what} has an oversized ${flag === 'L' ? 'long name' : 'pax header'}`)
        collect = flag
        collected = []
        if (size === 0) finishCollect()
        return
      }
      if (longName !== null && paxPath !== null) {
        fail(`${what} has an entry with both a long name and a pax path, which tar implementations read differently`)
      }
      let name
      if (longName !== null) {
        name = longName
      } else if (paxPath !== null) {
        name = paxPath
      } else {
        name = cstring(block, 0, 100)
        const prefix = cstring(block, 345, 155)
        if (prefix !== '') {
          // POSIX ustar ("ustar\0"): the prefix is part of the name. Old GNU
          // ("ustar  \0") keeps other data there, busybox would still use it.
          if (block.subarray(257, 263).toString('latin1') !== 'ustar\0') {
            fail(`${what} has a prefix field in an old-GNU header, which tar implementations read differently`)
          }
          name = prefix.endsWith('/') ? prefix + name : `${prefix}/${name}`
        }
      }
      longName = null
      paxPath = null
      let type
      if (flag === '0' || flag === '\0' || flag === '7') type = 'file'
      else if (flag === '5') type = 'directory'
      else if (flag === '1') type = 'hard link'
      else if (flag === '2') type = 'symbolic link'
      else if (flag === '3' || flag === '4') type = 'device'
      else if (flag === '6') type = 'FIFO'
      else type = `entry type ${JSON.stringify(flag)}`
      entry(name, type)
    }
    const gunzip = zlib.createGunzip()
    // After the end (the first zero block) only zero bytes may follow.
    const onlyZeros = (data) => {
      if (!data.every((byte) => byte === 0)) fail(`${what} has data after the end of the archive`)
    }
    gunzip.on('data', (chunk) => {
      if (ended) {
        onlyZeros(chunk)
        return
      }
      let data = pending.length > 0 ? Buffer.concat([pending, chunk]) : chunk
      while (!ended) {
        if (remaining > 0 || padding > 0) {
          const inData = remaining > 0
          const take = Math.min(inData ? remaining : padding, data.length)
          if (take === 0) break
          if (inData) {
            if (collect !== null) collected.push(Buffer.from(data.subarray(0, take)))
            remaining -= take
            if (remaining === 0 && collect !== null) finishCollect()
          } else {
            padding -= take
          }
          data = data.subarray(take)
          continue
        }
        if (data.length < 512) break
        header(data.subarray(0, 512))
        data = data.subarray(512)
      }
      if (ended) onlyZeros(data)
      pending = ended ? Buffer.alloc(0) : Buffer.from(data)
    })
    gunzip.on('end', () => {
      if (collect !== null || longName !== null || paxPath !== null ||
          (!ended && (remaining > 0 || padding > 0 || pending.length > 0))) {
        fail(`${what} is truncated`)
      }
      resolve(files)
    })
    gunzip.on('error', (error) => fail(`${what} cannot be read: ${error.message}`))
    stream.on('error', reject)
    stream.pipe(gunzip)
  })
}

async function archive () {
  const files = await readArchive(process.stdin)
  process.stdout.write(`OK  Storage archive of the backup (${files.size} files; only files and directories)\n`)
}

async function check () {
  let archiveInput
  try {
    archiveInput = fs.fstatSync(3)
  } catch {
    archiveInput = null
  }
  if (archiveInput === null || !(archiveInput.isFile() || archiveInput.isFIFO())) fail('check needs the Storage archive (storage.tar.gz) on fd 3')
  const files = await readArchive(fs.createReadStream(null, { fd: 3 }))
  const count = await readDump((relative, _attributes, number) => {
    if (!files.has(relative)) fail(`line ${number} of the Storage metadata of the backup names no regular file of its archive: ${JSON.stringify(relative)}`)
  })
  process.stdout.write(`OK  Storage metadata of the backup (${count} files)\n`)
}

async function apply () {
  const count = await readDump((relative, attributes, number) => {
    const file = safeFile(relative)
    if (file === null) fail(`line ${number} of the Storage metadata names no regular file of the archive: ${JSON.stringify(relative)}`)
    for (const [name, value] of attributes) xattr.setSync(file, name, value)
  })
  process.stdout.write(`OK  Storage metadata of ${count} files restored\n`)
}

// A Content-Type or Cache-Control from the database, or the fallback when it
// is missing, too long or has characters an HTTP header cannot carry.
function headerValue (value, fallback, label, object) {
  if (value === null || value === undefined || value === '') return fallback
  if (typeof value === 'string' && value.length <= MAX_HEADER_VALUE && HEADER_VALUE_PATTERN.test(value)) return value
  warn(`${object}: unusable ${label} in the database, using ${fallback}`)
  return fallback
}

async function repair () {
  // Files by their path below the layout prefix: BUCKET/NAME/VERSION.
  const byKey = new Map()
  for (const relative of regularFiles()) {
    const parts = relative.split('/')
    if (parts.length <= LAYOUT_PREFIX + 1) continue
    const key = parts.slice(LAYOUT_PREFIX).join('/')
    if (!byKey.has(key)) byKey.set(key, [])
    byKey.get(key).push(relative)
  }
  let objects = 0
  let repaired = 0
  let missing = 0
  let failed = 0
  await readLines(process.stdin, 'the object list', (text, number) => {
    const object = parseJson(text, number, 'the object list')
    if (!isPlainObject(object) || typeof object.bucket !== 'string' || typeof object.name !== 'string' ||
        (object.version !== null && object.version !== undefined && typeof object.version !== 'string')) {
      fail(`line ${number} of the object list is invalid`)
    }
    objects++
    const label = `${object.bucket}/${object.name}`
    const key = object.version ? `${label}/${object.version}` : label
    const matches = byKey.get(key) || []
    if (matches.length === 0) {
      missing++
      return
    }
    const contentType = headerValue(object.mimetype, 'application/octet-stream', 'mimetype', label)
    const cacheControl = headerValue(object.cacheControl, 'no-cache', 'cacheControl', label)
    for (const relative of matches) {
      const file = safeFile(relative)
      if (file === null) continue
      try {
        const present = new Set(userAttributes(file))
        let changed = false
        if (!present.has(CONTENT_TYPE)) {
          xattr.setSync(file, CONTENT_TYPE, contentType)
          changed = true
        }
        if (!present.has(CACHE_CONTROL)) {
          xattr.setSync(file, CACHE_CONTROL, cacheControl)
          changed = true
        }
        if (changed) repaired++
      } catch (error) {
        warn(`${label}: ${error.message}`)
        failed++
      }
    }
  })
  let message = `OK  Storage metadata checked for ${objects} objects, ${repaired} files repaired`
  if (missing > 0) message += ` (${missing} objects have no file)`
  if (failed > 0) message += ` (${failed} files could not be repaired, see the warnings)`
  process.stdout.write(message + '\n')
}

const run = { dump, archive, check, apply, repair }[command]
Promise.resolve()
  .then(run)
  .catch((error) => fail(error && error.message ? error.message : String(error)))
