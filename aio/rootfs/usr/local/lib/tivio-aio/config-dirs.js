'use strict'
// The directories of /config, their owners and modes, for init (as root),
// without ever following a link. /config belongs to PUID, so PUID can
// rename any entry there and put a symbolic link in its place (to /etc, to
// the image) at any moment; inside backups/ and exports/ (PUID's) it can do
// the same at any depth. A path-based chown -R or chmod as root could follow
// such a link; a check before it would race. So every directory is opened
// once with O_DIRECTORY | O_NOFOLLOW, relative to its already opened parent
// (/proc/self/fd/N/NAME, the openat of a path API), and changed through that
// descriptor (fchown, fchmod); everything else is changed with lchown, which
// never follows the last component, inside a parent held open.
//
//   node config-dirs.js ROOT SPEC
//
// ROOT is /config (a mount point: it cannot be swapped). SPEC is a JSON
// array of {path, uid, gid, mode, recursive, create, file}, applied in order:
//   path       relative to ROOT ("" is ROOT), '/' separated
//   create     missing directories on the way are created (mode 0700)
//   uid, gid   owner; with recursive also of everything below (only where
//              it differs; regular files with other hard links are left
//              alone with a warning)
//   mode       mode of the directory (or of the file)
//   file       path names a regular file (optional: missing is fine)
// A path whose directory is a link or not a directory fails the whole run
// (exit 1) with a message naming it; nothing below it is touched.

const fs = require('fs')
const C = fs.constants
const DIR_FLAGS = C.O_RDONLY | C.O_DIRECTORY | C.O_NOFOLLOW | C.O_NONBLOCK
const FILE_FLAGS = C.O_RDONLY | C.O_NOFOLLOW | C.O_NONBLOCK

function fail (message) {
  process.stderr.write(`tivio-aio: error: ${message}\n`)
  process.exit(1)
}

function warn (message) {
  process.stderr.write(`tivio-aio: warning: ${message}\n`)
}

// The path of NAME (a Buffer or string) inside the directory open as fd.
function at (fd, name) {
  return Buffer.concat([Buffer.from(`/proc/self/fd/${fd}/`), Buffer.isBuffer(name) ? name : Buffer.from(name)])
}

function openDirectory (parentFd, name, create, label) {
  try {
    return fs.openSync(at(parentFd, name), DIR_FLAGS)
  } catch (error) {
    if (error.code === 'ENOENT' && create) {
      fs.mkdirSync(at(parentFd, name), { mode: 0o700 })
      return openDirectory(parentFd, name, false, label)
    }
    if (error.code === 'ELOOP' || error.code === 'ENOTDIR') {
      fail(`${label} is a symbolic link or not a directory; put the directory itself there (or remove it)`)
    }
    if (error.code === 'ENOENT') return null
    throw error
  }
}

// Everything below the directory open as fd becomes uid:gid, where it is not
// already; links are changed themselves (lchown), never followed.
function ownTree (fd, uid, gid, label) {
  const stat = fs.fstatSync(fd)
  if (stat.uid !== uid || stat.gid !== gid) fs.fchownSync(fd, uid, gid)
  for (const name of fs.readdirSync(at(fd, ''), { encoding: 'buffer' })) {
    let child = null
    try {
      child = fs.openSync(at(fd, name), DIR_FLAGS)
    } catch (error) {
      if (error.code === 'ENOENT') continue
      if (error.code !== 'ELOOP' && error.code !== 'ENOTDIR') throw error
    }
    if (child !== null) {
      try {
        ownTree(child, uid, gid, `${label}/${name.toString()}`)
      } finally {
        fs.closeSync(child)
      }
      continue
    }
    let entry
    try {
      entry = fs.lstatSync(at(fd, name))
    } catch (error) {
      if (error.code === 'ENOENT') continue
      throw error
    }
    if (entry.uid === uid && entry.gid === gid) continue
    if (entry.isFile() && entry.nlink > 1) {
      warn(`${label}/${name.toString()} has other hard links; its owner is left as it is`)
      continue
    }
    fs.lchownSync(at(fd, name), uid, gid)
  }
}

const [root, specText] = process.argv.slice(2)
if (!root || !specText) fail('usage: config-dirs.js ROOT SPEC')
let rootFd
try {
  rootFd = fs.openSync(root, DIR_FLAGS)
} catch (error) {
  fail(`${root} is missing or not a directory; mount a host directory there`)
}

for (const item of JSON.parse(specText)) {
  const parts = item.path === '' ? [] : item.path.split('/')
  if (parts.some((part) => part === '' || part === '.' || part === '..')) fail(`invalid path in the spec: ${item.path}`)
  const last = item.file ? parts.pop() : null
  let fd = rootFd
  let label = root
  const opened = []
  let missing = false
  for (const part of parts) {
    label = `${label}/${part}`
    const next = openDirectory(fd, part, Boolean(item.create), label)
    if (next === null) {
      missing = true
      break
    }
    opened.push(next)
    fd = next
  }
  if (!missing) {
    if (last !== null) {
      label = `${label}/${last}`
      let fileFd = null
      try {
        fileFd = fs.openSync(at(fd, last), FILE_FLAGS)
      } catch (error) {
        if (error.code === 'ELOOP') fail(`${label} is a symbolic link; put the file itself there`)
        if (error.code !== 'ENOENT') throw error
      }
      if (fileFd !== null) {
        if (!fs.fstatSync(fileFd).isFile()) fail(`${label} is not a regular file`)
        if (item.uid !== undefined) fs.fchownSync(fileFd, item.uid, item.gid)
        if (item.mode !== undefined) fs.fchmodSync(fileFd, item.mode)
        fs.closeSync(fileFd)
      }
    } else {
      if (item.uid !== undefined) {
        if (item.recursive) {
          ownTree(fd, item.uid, item.gid, label)
        } else {
          const stat = fs.fstatSync(fd)
          if (stat.uid !== item.uid || stat.gid !== item.gid) fs.fchownSync(fd, item.uid, item.gid)
        }
      }
      if (item.mode !== undefined) fs.fchmodSync(fd, item.mode)
    }
  }
  for (const opened_fd of opened) fs.closeSync(opened_fd)
}
