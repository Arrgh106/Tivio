'use strict'
// The directories of /config, their owners and modes, for init (as root),
// without ever following a link. /config belongs to PUID, so PUID can
// rename any entry there and put a symbolic link, or another directory of
// /config, in its place at any moment; inside backups/ and exports/
// (PUID's) it can swap entries at any depth. A path-based chown -R or chmod
// as root could follow such a link; a check before it would race. So:
//  - every directory is opened once with O_DIRECTORY | O_NOFOLLOW, relative
//    to its already opened parent (/proc/self/fd/N/NAME, the openat of a
//    path API), and changed through that descriptor (fchown, fchmod);
//  - every other entry is opened with O_NOFOLLOW | O_NONBLOCK and changed
//    only when the opened file is a regular file without other hard links
//    (fchown on that descriptor); symbolic links and anything else are left
//    alone (who owns a symbolic link grants nothing);
//  - a tree's top directory must belong to its owner, root (just created)
//    or PUID; one that belongs to another service, i.e. another directory
//    of /config renamed into its place, stops the start. Inside a tree,
//    entries of another service (in PUID's trees also root's) are left
//    alone, so a renamed tree can never hand the database or the Caddy
//    keys to someone else.
//
//   node config-dirs.js ROOT SPEC USERS
//
// ROOT is /config (a mount point: it cannot be swapped). USERS is JSON
// {puid, services: [uid...]} (the uids of postgres and the tivio-* users).
// SPEC is a JSON array of {path, uid, gid, mode, recursive, create, file},
// applied in order:
//   path       relative to ROOT ("" is ROOT), '/' separated
//   create     missing directories on the way are created (mode 0700)
//   uid, gid   owner; with recursive also of everything below (only where
//              it differs)
//   mode       mode of the directory (set before a recursive walk, so a
//              directory PUID swapped in is no longer writable for it
//              during the walk) or of the file
//   file       path names a regular file (optional: missing is fine)
// A path whose directory is a link or not a directory, a tree that belongs
// to another service and a hard-linked file item fail the whole run (exit
// 1) with a message naming it; nothing below it is touched.

const fs = require('fs')
const C = fs.constants
const DIR_FLAGS = C.O_RDONLY | C.O_DIRECTORY | C.O_NOFOLLOW | C.O_NONBLOCK
const ENTRY_FLAGS = C.O_RDONLY | C.O_NOFOLLOW | C.O_NONBLOCK | C.O_NOCTTY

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
// already. Entries owned by a uid in `protect` are left alone (with a
// warning), as are links, hard-linked files and anything but regular files
// and directories.
function ownTree (fd, uid, gid, label, protect) {
  const stat = fs.fstatSync(fd)
  if (stat.uid !== uid || stat.gid !== gid) fs.fchownSync(fd, uid, gid)
  for (const name of fs.readdirSync(at(fd, ''), { encoding: 'buffer' })) {
    const entryLabel = `${label}/${name.toString()}`
    let entry
    try {
      // Only to avoid opening what is no file or directory (a device has
      // side effects on open); the decision is made on the opened file.
      entry = fs.lstatSync(at(fd, name))
    } catch (error) {
      if (error.code === 'ENOENT') continue
      throw error
    }
    if (entry.isSymbolicLink()) continue
    if (!entry.isFile() && !entry.isDirectory()) {
      warn(`${entryLabel} is neither a file nor a directory; left as it is`)
      continue
    }
    let child
    try {
      child = fs.openSync(at(fd, name), entry.isDirectory() ? DIR_FLAGS : ENTRY_FLAGS)
    } catch (error) {
      if (error.code === 'ENOENT' || error.code === 'ELOOP' || error.code === 'ENOTDIR' || error.code === 'ENXIO') continue
      throw error
    }
    try {
      const opened = fs.fstatSync(child)
      if (opened.uid === uid && opened.gid === gid && !opened.isDirectory()) continue
      if (protect.has(opened.uid)) {
        warn(`${entryLabel} belongs to ${opened.uid === 0 ? 'root' : 'another service'}; left as it is`)
        continue
      }
      if (opened.isDirectory()) {
        ownTree(child, uid, gid, entryLabel, protect)
      } else if (opened.isFile() && opened.nlink === 1) {
        fs.fchownSync(child, uid, gid)
      } else if (opened.isFile()) {
        warn(`${entryLabel} has other hard links; its owner is left as it is`)
      } else {
        warn(`${entryLabel} is neither a file nor a directory; left as it is`)
      }
    } finally {
      fs.closeSync(child)
    }
  }
}

const [root, specText, usersText] = process.argv.slice(2)
if (!root || !specText || !usersText) fail('usage: config-dirs.js ROOT SPEC USERS')
const users = JSON.parse(usersText)
if (!Number.isInteger(users.puid) || !Array.isArray(users.services)) fail('invalid USERS')
const services = new Set(users.services.filter((id) => Number.isInteger(id) && id !== users.puid))
let rootFd
try {
  rootFd = fs.openSync(root, DIR_FLAGS)
} catch (error) {
  fail(`${root} is missing or not a directory; mount a host directory there`)
}

// The tree must be this one's: its owner, root (just created) or PUID (a
// directory the user made); never another service's.
function checkOwner (fd, item, label) {
  const owner = fs.fstatSync(fd).uid
  if (owner !== item.uid && owner !== 0 && owner !== users.puid && services.has(owner)) {
    fail(`${label} belongs to another service (uid ${owner}); a directory of ${root} was moved there. Put the directories back (or remove ${label}) and start again`)
  }
}

const spec = JSON.parse(specText)
// First every tree that exists is checked, before anything is created or
// changed: a refused start leaves /config as it was.
for (const item of spec) {
  if (item.uid === undefined || item.file || item.path === '') continue
  let fd = rootFd
  let label = root
  const opened = []
  for (const part of item.path.split('/')) {
    label = `${label}/${part}`
    fd = openDirectory(fd, part, false, label)
    if (fd === null) break
    opened.push(fd)
  }
  if (fd !== null) checkOwner(fd, item, label)
  for (const openedFd of opened) fs.closeSync(openedFd)
}

for (const item of spec) {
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
        fileFd = fs.openSync(at(fd, last), ENTRY_FLAGS)
      } catch (error) {
        if (error.code === 'ELOOP') fail(`${label} is a symbolic link; put the file itself there`)
        if (error.code !== 'ENOENT') throw error
      }
      if (fileFd !== null) {
        const stat = fs.fstatSync(fileFd)
        if (!stat.isFile()) fail(`${label} is not a regular file`)
        if (stat.nlink !== 1) fail(`${label} has other hard links; put a file of its own there`)
        if (item.uid !== undefined) fs.fchownSync(fileFd, item.uid, item.gid)
        if (item.mode !== undefined) fs.fchmodSync(fileFd, item.mode)
        fs.closeSync(fileFd)
      }
    } else {
      if (item.uid !== undefined) {
        checkOwner(fd, item, label)
        if (item.mode !== undefined) fs.fchmodSync(fd, item.mode)
        if (item.recursive) {
          // Never hand over what belongs to another service; to PUID not
          // even what belongs to root (in a service's tree, root's entries
          // are the directories init just created).
          const protect = new Set(services)
          protect.delete(item.uid)
          if (item.uid === users.puid) protect.add(0)
          ownTree(fd, item.uid, item.gid, label, protect)
        } else {
          const stat = fs.fstatSync(fd)
          if (stat.uid !== item.uid || stat.gid !== item.gid) fs.fchownSync(fd, item.uid, item.gid)
        }
      } else if (item.mode !== undefined) {
        fs.fchmodSync(fd, item.mode)
      }
    }
  }
  for (const openedFd of opened) fs.closeSync(openedFd)
}
