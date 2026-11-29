'use strict'
// The directories of /config, their owners and modes, for init (as root),
// without ever following a link. /config belongs to PUID, so PUID can
// rename any entry there and put a symbolic link, another directory of
// /config or a directory of its own in its place at any moment; inside
// backups/ and exports/ (PUID's) it can swap entries at any depth. A
// path-based chown -R or chmod as root could follow such a link; a check
// before it would race. So:
//  - every directory is opened once with O_DIRECTORY | O_NOFOLLOW, relative
//    to its already opened parent (/proc/self/fd/N/NAME, the openat of a
//    path API), and changed through that descriptor (fchown, fchmod);
//  - every other entry is opened with O_NOFOLLOW | O_NONBLOCK and changed
//    only when the opened file is a regular file without other hard links
//    (fchown on that descriptor); symbolic links and anything else are left
//    alone (who owns a symbolic link grants nothing);
//  - the walk is iterative (no recursion; one descriptor per level, and
//    running out of descriptors is a clear refusal).
// Who may own a tree's top directory:
//  - PUID's trees (backups, exports): anyone but a service (root, an old
//    PUID, a host user). One that belongs to a service, i.e. a directory of
//    /config renamed into its place, stops the start. Inside, entries of
//    root and of the services are never handed to PUID.
//  - A service's tree (postgres, storage, caddy, cache): that service. Any
//    other owner (root, PUID, a host user) only for a tree that holds
//    nothing but directories (made by init in this run, or folders the user
//    made in advance); it is taken over. Otherwise PUID could put a tree of
//    its own there (a database cluster with an archive_command, a Caddy
//    configuration) and have it run as the service. Anything else stops the
//    start, naming the host command for a tree that really is the
//    service's. Inside a service's tree, root's entries are handed over
//    (init's own directories), other services' are left alone, and one of
//    PUID or of any other user stops the start: if it were only skipped,
//    the service could still read it.
//
//   node config-dirs.js ROOT SPEC USERS
//
// ROOT is /config (a mount point: it cannot be swapped). USERS is JSON
// {puid, services: [uid...]} (the uids of postgres and the tivio-* users;
// every owner in SPEC but PUID must be one of them, PUID must not).
// SPEC is a JSON array of {path, uid, gid, user, mode, recursive, create,
// file}, applied in order:
//   path       relative to ROOT ("" is ROOT), '/' separated
//   create     missing directories on the way are created (mode 0700)
//   uid, gid   owner; with recursive also of everything below (only where
//              it differs); user is its name for messages
//   mode       mode of the directory (set right after its owner, before a
//              recursive walk, so a directory PUID swapped in is no longer
//              writable for it during the walk) or of the file
//   file       path names a regular file (optional: missing is fine)
// A path whose directory is a link or not a directory, a tree that may not
// be taken over and a hard-linked file item fail the whole run (exit 1)
// with a message naming it.

const fs = require('fs')
const C = fs.constants
const DIR_FLAGS = C.O_RDONLY | C.O_DIRECTORY | C.O_NOFOLLOW | C.O_NONBLOCK
const ENTRY_FLAGS = C.O_RDONLY | C.O_NOFOLLOW | C.O_NONBLOCK | C.O_NOCTTY
const SKIP = 0
const DESCEND = 1
const STOP = 2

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

function tooDeep (label, levels) {
  fail(`${label} holds a tree nested too deeply to walk (more than ${levels} levels, the limit of open files was reached); flatten or remove that tree and start again`)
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

// Visits everything below the directory open as topFd, depth first and
// without recursion. visit(fd, stat, label) gets each entry: fd and the
// fstat of the opened entry for files and directories, fd null and the
// lstat for links and anything else (never opened: a device has side
// effects on open). It returns SKIP, DESCEND (a directory: its entries are
// read after visit returns, so visit can change its owner and mode first)
// or STOP. Returns false when stopped.
function walkTree (topFd, label, visit) {
  const frames = []
  const push = (fd, frameLabel) => {
    let names
    try {
      names = fs.readdirSync(at(fd, ''), { encoding: 'buffer' })
    } catch (error) {
      if (error.code === 'EMFILE' || error.code === 'ENFILE') tooDeep(label, frames.length)
      throw error
    }
    frames.push({ fd, label: frameLabel, names, next: 0 })
  }
  try {
    push(topFd, label)
    while (frames.length > 0) {
      const frame = frames[frames.length - 1]
      if (frame.next === frame.names.length) {
        frames.pop()
        if (frame.fd !== topFd) fs.closeSync(frame.fd)
        continue
      }
      const name = frame.names[frame.next++]
      const entryLabel = `${frame.label}/${name.toString()}`
      let entry
      try {
        entry = fs.lstatSync(at(frame.fd, name))
      } catch (error) {
        if (error.code === 'ENOENT') continue
        throw error
      }
      if (!entry.isFile() && !entry.isDirectory()) {
        if (visit(null, entry, entryLabel) === STOP) return false
        continue
      }
      let child
      try {
        child = fs.openSync(at(frame.fd, name), entry.isDirectory() ? DIR_FLAGS : ENTRY_FLAGS)
      } catch (error) {
        if (error.code === 'EMFILE' || error.code === 'ENFILE') tooDeep(label, frames.length)
        // Swapped since the lstat: a link (ELOOP), a file for a directory
        // (ENOTDIR), a socket (ENXIO) or gone. Left alone.
        if (error.code === 'ENOENT' || error.code === 'ELOOP' || error.code === 'ENOTDIR' || error.code === 'ENXIO') continue
        throw error
      }
      let action
      try {
        const opened = fs.fstatSync(child)
        action = visit(child, opened, entryLabel)
        if (action === DESCEND && opened.isDirectory()) {
          push(child, entryLabel)
          child = null
        }
      } finally {
        if (child !== null) fs.closeSync(child)
      }
      if (action === STOP) return false
    }
    return true
  } finally {
    for (const frame of frames) if (frame.fd !== topFd) fs.closeSync(frame.fd)
  }
}

const [root, specText, usersText] = process.argv.slice(2)
if (!root || !specText || !usersText) fail('usage: config-dirs.js ROOT SPEC USERS')
const users = JSON.parse(usersText)
if (!Number.isInteger(users.puid) || !Array.isArray(users.services) || !users.services.every(Number.isInteger)) fail('invalid USERS')
if (users.services.includes(users.puid)) fail(`PUID ${users.puid} is the uid of a service user of the image; choose another PUID`)
const services = new Set(users.services)
const spec = JSON.parse(specText)
// Fail closed: without the service uids nothing below could be protected.
for (const item of spec) {
  if (item.uid !== undefined && item.uid !== users.puid && !services.has(item.uid)) {
    fail(`the service users could not be read (uid ${item.uid} of ${item.user || item.path} is not among them); not starting without them`)
  }
}
let rootFd
try {
  rootFd = fs.openSync(root, DIR_FLAGS)
} catch (error) {
  fail(`${root} is missing or not a directory; mount a host directory there`)
}

function who (uid) {
  if (uid === 0) return 'root'
  if (uid === users.puid) return `PUID (uid ${uid})`
  return `uid ${uid}`
}

// What to run on the host when the tree really is that service's.
function hostFix (item, label) {
  return `If it really is the data of ${item.user} (for example ${root} was copied from another host or by a tool running as another user), run on the host: chown -R ${item.uid}:${item.gid} <host folder of ${root}>${label.slice(root.length)} (see the README). Otherwise put the directories back or remove ${label}. Then start again`
}

// A tree that holds nothing but directories of root or of its top's owner
// (no file, no link, nothing else): nothing in it a service could run.
function onlyDirectories (fd, owner, label) {
  return walkTree(fd, label, (child, stat) => {
    if (child === null || !stat.isDirectory()) return STOP
    if (stat.uid !== 0 && stat.uid !== owner) return STOP
    return DESCEND
  })
}

// 'own', or 'claim' (a service's tree that is not yet that service's and
// holds only directories); fails for anything else.
function treeMode (fd, item, label) {
  const owner = fs.fstatSync(fd).uid
  if (owner === item.uid) return 'own'
  if (services.has(owner)) {
    fail(`${label} belongs to another service (uid ${owner}); a directory of ${root} was moved there. ${hostFix(item, label)}`)
  }
  if (item.uid === users.puid) return 'own'
  if (onlyDirectories(fd, owner, label)) return 'claim'
  fail(`${label} belongs to ${who(owner)}, not to ${item.user} (uid ${item.uid}), and is not empty; only an empty directory is taken over. ${hostFix(item, label)}`)
}

// Everything below the directory open as fd becomes item.uid:gid, where it
// is not already (see the top of this file for what is left alone or
// refused). kind: 'puid' (PUID's tree), 'service' (a service's own tree) or
// 'claim' (a service's tree being taken over: only directories, which
// become 0700; formerOwner is the top's owner before).
function ownTree (fd, item, label, kind, formerOwner) {
  const { uid, gid } = item
  walkTree(fd, label, (child, stat, entryLabel) => {
    if (kind === 'claim') {
      if (child === null || !stat.isDirectory() || (stat.uid !== 0 && stat.uid !== formerOwner && stat.uid !== uid)) {
        fail(`${entryLabel} appeared while ${label} was taken over for ${item.user}; remove it and start again`)
      }
      if (stat.uid !== uid || stat.gid !== gid) fs.fchownSync(child, uid, gid)
      fs.fchmodSync(child, 0o700)
      return DESCEND
    }
    if (child === null) {
      if (!stat.isSymbolicLink()) warn(`${entryLabel} is neither a file nor a directory; left as it is`)
      return SKIP
    }
    if (stat.uid !== uid && services.has(stat.uid)) {
      warn(`${entryLabel} belongs to another service; left as it is`)
      return SKIP
    }
    if (kind === 'puid' && stat.uid === 0) {
      warn(`${entryLabel} belongs to root; left as it is`)
      return SKIP
    }
    if (kind === 'service' && stat.uid !== uid && stat.uid !== 0) {
      fail(`${entryLabel} belongs to ${who(stat.uid)}, not to ${item.user}; it is not handed to the service. If it really is the data of ${item.user}, run on the host: chown -R ${uid}:${gid} <host folder of ${root}>${label.slice(root.length)}. Otherwise remove it. Then start again`)
    }
    if (stat.isDirectory()) {
      if (stat.uid !== uid || stat.gid !== gid) fs.fchownSync(child, uid, gid)
      return DESCEND
    }
    if (stat.uid === uid && stat.gid === gid) return SKIP
    if (stat.isFile() && stat.nlink === 1) {
      fs.fchownSync(child, uid, gid)
    } else if (stat.isFile()) {
      warn(`${entryLabel} has other hard links; its owner is left as it is`)
    } else {
      warn(`${entryLabel} is neither a file nor a directory; left as it is`)
    }
    return SKIP
  })
}

// First every tree that exists is checked, before anything is created or
// changed: a refused start leaves /config as it was.
for (const item of spec) {
  if (item.uid === undefined || !item.recursive || item.file || item.path === '') continue
  let fd = rootFd
  let label = root
  const opened = []
  for (const part of item.path.split('/')) {
    label = `${label}/${part}`
    fd = openDirectory(fd, part, false, label)
    if (fd === null) break
    opened.push(fd)
  }
  if (fd !== null) treeMode(fd, item, label)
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
    } else if (item.uid !== undefined && item.recursive) {
      // Decided again on the descriptor actually used. The owner changes
      // before the mode: while PUID still owns the directory, it could undo
      // a mode set first.
      const mode = treeMode(fd, item, label)
      const stat = fs.fstatSync(fd)
      if (stat.uid !== item.uid || stat.gid !== item.gid) fs.fchownSync(fd, item.uid, item.gid)
      if (item.mode !== undefined) fs.fchmodSync(fd, item.mode)
      const kind = mode === 'claim' ? 'claim' : item.uid === users.puid ? 'puid' : 'service'
      ownTree(fd, item, label, kind, stat.uid)
    } else if (item.uid !== undefined) {
      // ROOT itself (a mount point, not swappable): owner and mode only.
      const stat = fs.fstatSync(fd)
      if (stat.uid !== item.uid || stat.gid !== item.gid) fs.fchownSync(fd, item.uid, item.gid)
      if (item.mode !== undefined) fs.fchmodSync(fd, item.mode)
    } else if (item.mode !== undefined) {
      fs.fchmodSync(fd, item.mode)
    }
  }
  for (const openedFd of opened) fs.closeSync(openedFd)
}
