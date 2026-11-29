'use strict'
// Extended attributes of the Storage files (file backend), for backup and
// restore (scripts/lib/backup.sh). Storage keeps the metadata of every object
// in user.* attributes of its file (user.supabase.content-type,
// user.supabase.cache-control, user.supabase.etag); a GET of a file without
// them fails with ENODATA (HTTP 500). The busybox tar of the Storage images
// does not keep them, so a backup carries them in storage-xattrs.jsonl.
//
// Runs with the Node and the fs-xattr module of the Storage API (NODE_PATH:
// its node_modules), as the user that owns the Storage files:
//
//   node storage-xattrs.js dump DIR     the user.* attributes of every regular
//                                       file below DIR, to stdout
//   node storage-xattrs.js apply DIR    set the attributes of such a dump
//                                       (stdin) on the files below DIR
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
const readline = require('readline')
const xattr = require('fs-xattr')

const HEADER = { format: 'tivio-storage-xattrs', version: 1 }
const CONTENT_TYPE = 'user.supabase.content-type'
const CACHE_CONTROL = 'user.supabase.cache-control'
const MAX_VALUE = 65536
const NAME_PATTERN = /^user\.[\x21-\x7e]{1,250}$/

function fail (message) {
  process.stderr.write(`storage-xattrs: ${message}\n`)
  process.exit(1)
}

const [command, rootArgument] = process.argv.slice(2)
if (!['dump', 'apply', 'repair'].includes(command) || !rootArgument) {
  fail('usage: storage-xattrs.js dump|apply|repair DIR')
}
let root
try {
  root = fs.realpathSync(rootArgument)
  if (!fs.lstatSync(root).isDirectory()) fail(`not a directory: ${rootArgument}`)
} catch (error) {
  fail(`cannot open ${rootArgument}: ${error.message}`)
}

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

// The absolute path of a regular file at relative, which must not leave root
// or pass through a link; null when there is no such file.
function safeFile (relative) {
  if (typeof relative !== 'string' || relative === '' || relative.includes('\0')) return null
  const parts = relative.split('/')
  if (parts.some((part) => part === '' || part === '.' || part === '..')) return null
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

async function readLines (handleLine) {
  const lines = readline.createInterface({ input: process.stdin, crlfDelay: Infinity })
  let number = 0
  for await (const line of lines) {
    number++
    if (line.trim() === '') continue
    let value
    try {
      value = JSON.parse(line)
    } catch {
      fail(`line ${number} of the input is not JSON`)
    }
    handleLine(value, number)
  }
  return number
}

function dump () {
  const out = [JSON.stringify(HEADER)]
  let count = 0
  for (const relative of regularFiles()) {
    const file = path.join(root, relative)
    const names = userAttributes(file)
    if (names.length === 0) continue
    const attributes = {}
    for (const name of names.sort()) attributes[name] = xattr.getSync(file, name).toString('base64')
    out.push(JSON.stringify({ path: relative, xattrs: attributes }))
    count++
  }
  process.stdout.write(out.join('\n') + '\n')
  process.stderr.write(`OK  Storage metadata of ${count} files saved\n`)
}

async function apply () {
  let header = false
  let count = 0
  await readLines((entry, number) => {
    if (!header) {
      if (entry === null || entry.format !== HEADER.format || entry.version !== HEADER.version) {
        fail('the Storage metadata of the backup has an unknown format')
      }
      header = true
      return
    }
    if (entry === null || typeof entry !== 'object' || typeof entry.xattrs !== 'object' || entry.xattrs === null) {
      fail(`line ${number} of the Storage metadata is invalid`)
    }
    const file = safeFile(entry.path)
    if (file === null) fail(`line ${number} of the Storage metadata names no regular file of the archive`)
    for (const [name, encoded] of Object.entries(entry.xattrs)) {
      if (!NAME_PATTERN.test(name) || typeof encoded !== 'string' || !/^[A-Za-z0-9+/]*={0,2}$/.test(encoded)) {
        fail(`line ${number} of the Storage metadata has an invalid attribute`)
      }
      const value = Buffer.from(encoded, 'base64')
      if (value.length > MAX_VALUE) fail(`line ${number} of the Storage metadata has an oversized attribute`)
      xattr.setSync(file, name, value)
    }
    count++
  })
  if (!header) fail('the Storage metadata of the backup is empty')
  process.stdout.write(`OK  Storage metadata of ${count} files restored\n`)
}

async function repair () {
  // Files by their last path component; an object's file ends with
  // BUCKET/NAME/VERSION (or BUCKET/NAME-$v-VERSION, or BUCKET/NAME without a
  // version) below the tenant directories.
  const byBasename = new Map()
  for (const relative of regularFiles()) {
    const base = relative.slice(relative.lastIndexOf('/') + 1)
    if (!byBasename.has(base)) byBasename.set(base, [])
    byBasename.get(base).push(relative)
  }
  let objects = 0
  let repaired = 0
  let missing = 0
  await readLines((object, number) => {
    if (object === null || typeof object.bucket !== 'string' || typeof object.name !== 'string' ||
        (object.version !== null && object.version !== undefined && typeof object.version !== 'string')) {
      fail(`line ${number} of the object list is invalid`)
    }
    objects++
    const key = `${object.bucket}/${object.name}`
    const suffixes = object.version ? [`${key}/${object.version}`, `${key}-$v-${object.version}`] : [key]
    const matches = new Set()
    for (const suffix of suffixes) {
      for (const relative of byBasename.get(suffix.slice(suffix.lastIndexOf('/') + 1)) || []) {
        if (relative === suffix || relative.endsWith(`/${suffix}`)) matches.add(relative)
      }
    }
    if (matches.size === 0) {
      missing++
      return
    }
    const contentType = typeof object.mimetype === 'string' && object.mimetype !== '' ? object.mimetype : 'application/octet-stream'
    const cacheControl = typeof object.cacheControl === 'string' && object.cacheControl !== '' ? object.cacheControl : 'no-cache'
    for (const relative of matches) {
      const file = safeFile(relative)
      if (file === null) continue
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
    }
  })
  let message = `OK  Storage metadata checked for ${objects} objects, ${repaired} files repaired`
  if (missing > 0) message += ` (${missing} objects have no file)`
  process.stdout.write(message + '\n')
}

const run = { dump, apply, repair }[command]
Promise.resolve()
  .then(run)
  .catch((error) => fail(error && error.message ? error.message : String(error)))
