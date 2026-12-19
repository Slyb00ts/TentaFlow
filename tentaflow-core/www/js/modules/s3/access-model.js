// ===== File: modules/s3/access-model.js - who may use a bucket, as one list =====
//
// A person sees one list: who, what, where. The server keeps two things
// (S3-7-KOMUNIKATY.md §2, `BucketAccessGet`): the access list holds rights to
// the whole bucket (`grants`), the bucket policy holds rights to one folder.
// This file reads both into rows and writes one change back into them. A
// policy statement of another shape is kept untouched and shown as a rule of
// its own: rewriting what we do not fully understand would change who gets in.

export const LEVELS = ['read', 'write', 'full', 'deny'];
const ACTIONS = { read: ['read'], write: ['read', 'write'], full: ['read', 'write', 'admin'], deny: ['read', 'write', 'admin'] };

const OBJECT_READ = ['s3:GetObject', 's3:GetObjectVersion', 's3:GetObjectAttributes', 's3:GetObjectTagging', 's3:GetObjectRetention', 's3:GetObjectLegalHold'];
const OBJECT_WRITE = [...OBJECT_READ, 's3:PutObject', 's3:PutObjectTagging', 's3:DeleteObject', 's3:AbortMultipartUpload', 's3:ListMultipartUploadParts'];
const LISTING = ['s3:ListBucket', 's3:ListBucketVersions'];

const list = (v) => (Array.isArray(v) ? v : v == null ? [] : [v]);
const sameList = (a, b) => a.length === b.length && a.every((x) => b.includes(x));

/** `eksport/` of "eksport", "/eksport/" or " eksport/2026 "; empty when no folder is named. */
export function folderPath(typed) {
  const path = String(typed ?? '').trim().replace(/^\/+|\/+$/g, '');
  return path ? `${path}/` : '';
}

/** A folder name a policy pattern cannot hold: `*` and `?` stand for other characters there. */
export const isPattern = (folder) => /[*?]/.test(folder) || folder.includes('${');

// ---- the access list --------------------------------------------------------

/** What the entries of one subject add up to: a level, or the bare actions when they are no level. */
export function levelOf(grants) {
  const of = (effect) => new Set(grants.filter((g) => g.effect === effect).flatMap((g) => (g.action === '*' ? ['read', 'write', 'admin'] : [g.action])));
  const allow = [...of('allow')];
  const deny = [...of('deny')];
  if (!deny.length) {
    const level = ['read', 'write', 'full'].find((l) => sameList(ACTIONS[l], allow));
    if (level) return { level };
  } else if (!allow.length && deny.includes('read') && deny.includes('write')) return { level: 'deny' };
  return { level: 'mixed', allow, deny };
}

const grantsOf = (subject, level) => ACTIONS[level].map((action) => ({
  subjectType: subject.type, subjectId: subject.id, action, effect: level === 'deny' ? 'deny' : 'allow',
}));

// ---- the policy ---------------------------------------------------------------

function parsePolicy(text) {
  if (!text) return { doc: null, statements: [] };
  const doc = JSON.parse(text);
  return { doc, statements: list(doc.Statement) };
}

const principalsOf = (st) => (st.Principal && typeof st.Principal === 'object' && Object.keys(st.Principal).length === 1 ? list(st.Principal.AWS) : []);
const extraKeys = (st, known) => Object.keys(st).some((k) => !known.includes(k));

/**
 * A statement about folders, as this console writes it: the objects of
 * `folders`, or the listing of them. `null` for any other shape.
 */
function folderStatement(st, bucket) {
  const who = principalsOf(st);
  if (!who.length || who.includes('*') || extraKeys(st, ['Sid', 'Effect', 'Principal', 'Action', 'Resource', 'Condition'])) return null;
  const actions = list(st.Action);
  const root = `arn:aws:s3:::${bucket}`;
  const folderIn = (pattern) => {
    const m = /^(.+\/)\*$/.exec(pattern);
    return m && !isPattern(m[1]) ? m[1] : null;
  };
  if (st.Condition === undefined) {
    const folders = list(st.Resource).map((r) => (String(r).startsWith(`${root}/`) ? folderIn(String(r).slice(root.length + 1)) : null));
    if (!folders.length || folders.includes(null)) return null;
    return { part: 'objects', who, folders, actions, effect: st.Effect };
  }
  const prefixes = Object.keys(st.Condition).length === 1 && st.Condition.StringLike && Object.keys(st.Condition.StringLike).length === 1
    ? list(st.Condition.StringLike['s3:prefix']) : [];
  const folders = prefixes.map((p) => folderIn(String(p)));
  if (!folders.length || folders.includes(null) || !sameList(list(st.Resource), [root]) || !actions.every((a) => LISTING.includes(a))) return null;
  return { part: 'listing', who, folders, actions, effect: st.Effect };
}

/** The level of one person in one folder, or `null` when the actions are none of ours. */
function folderLevel(effect, actions) {
  if (effect === 'Deny') return sameList(actions, ['s3:*']) ? 'deny' : null;
  if (effect !== 'Allow') return null;
  if (sameList(actions, OBJECT_READ)) return 'read';
  return sameList(actions, OBJECT_WRITE) ? 'write' : null;
}

/** `{ type, name }` of `arn:aws:iam::<org>:user/<login>`. */
export function principalOf(arn) {
  const m = /^arn:aws:iam::([^:]*):(user|group|key)\/(.+)$/.exec(String(arn));
  return m ? { org: m[1], type: m[2], name: m[3] } : { org: '', type: 'other', name: String(arn) };
}

export const arnOf = (org, subject) => `arn:aws:iam::${org}:${subject.type}/${subject.login}`;

/** The organization the policy's own principals name, when they agree. */
export function organizationIn(text) {
  const orgs = new Set(parsePolicy(text).statements.flatMap(principalsOf).map((a) => principalOf(a).org).filter(Boolean));
  return orgs.size === 1 ? [...orgs][0] : null;
}

const statementsFor = (bucket, arn, folder, level) => {
  const who = { Principal: { AWS: [arn] } };
  const deny = level === 'deny';
  const effect = deny ? 'Deny' : 'Allow';
  return [
    { Effect: effect, ...who, Action: deny ? ['s3:*'] : level === 'write' ? OBJECT_WRITE : OBJECT_READ, Resource: [`arn:aws:s3:::${bucket}/${folder}*`] },
    { Effect: effect, ...who, Action: LISTING, Resource: [`arn:aws:s3:::${bucket}`], Condition: { StringLike: { 's3:prefix': [`${folder}*`] } } },
  ];
};

/** One statement without `arn` in `folder`; what it says about others, or about their other folders, stays. */
function without(st, known, arn, folder) {
  if (!known || !known.who.includes(arn) || !known.folders.includes(folder)) return [st];
  const pattern = (f) => (known.part === 'objects' ? String(list(st.Resource)[0]).slice(0, -known.folders[0].length - 1) + f : f);
  const limited = (folders) => {
    const all = folders.map((f) => `${pattern(f)}*`);
    return known.part === 'objects' ? { Resource: all } : { Condition: { StringLike: { 's3:prefix': all } } };
  };
  const out = [];
  const others = known.who.filter((a) => a !== arn);
  const elsewhere = known.folders.filter((f) => f !== folder);
  if (others.length) out.push({ ...st, Principal: { AWS: others } });
  if (elsewhere.length) out.push({ ...st, ...(others.length ? { Sid: undefined } : {}), Principal: { AWS: [arn] }, ...limited(elsewhere) });
  return out;
}

// ---- both together --------------------------------------------------------------

/**
 * The rows of "Dostęp": `{ id, kind, type, subjectId, arn, name, members,
 * level, allow, deny, folder, owner }`. `kind` is `grant` (the whole bucket),
 * `folder`, or `rule` (a statement of another shape, with its JSON).
 * `known({ type, name })` gives the name of a principal as a person knows it.
 */
export function accessRows(access, bucket, known = () => null) {
  const rows = [];
  const named = new Map((access.names || []).map((n) => [`${n.subjectType}:${n.subjectId}`, n]));
  const bySubject = new Map();
  for (const g of access.grants || []) {
    const id = `${g.subjectType}:${g.subjectId}`;
    bySubject.set(id, [...(bySubject.get(id) || []), g]);
  }
  const ownerType = access.owner.startsWith('user:') ? 'user' : 'key';
  const ownerGrants = [...bySubject.keys()].find((id) => (ownerType === 'user' ? id === access.owner : id.startsWith('key:') && named.get(id)?.name === access.ownerName));
  rows.push({ id: 'owner', kind: 'owner', type: ownerType, name: access.ownerName || '', level: 'full', folder: null, members: null });
  for (const [id, grants] of bySubject) {
    // The owner has every right already; a second line about the same person would only confuse.
    const level = levelOf(grants);
    if (id === ownerGrants && level.level !== 'deny' && level.level !== 'mixed') continue;
    const n = named.get(id);
    rows.push({ id, kind: 'grant', type: grants[0].subjectType, subjectId: grants[0].subjectId, name: n?.name || '', members: n?.members ?? null, folder: null, ...level });
  }
  const folders = new Map();
  parsePolicy(access.policy).statements.forEach((st, index) => {
    const f = folderStatement(st, bucket);
    const level = f?.part === 'objects' ? folderLevel(f.effect, f.actions) : null;
    if (f?.part === 'listing' || level) {
      for (const arn of f.who) {
        for (const folder of f.folders) {
          const id = `${arn}|${folder}`;
          const at = folders.get(id) || { arn, folder, levels: new Set(), index };
          if (level) at.levels.add(level);
          folders.set(id, at);
        }
      }
      return;
    }
    rows.push({ id: `rule:${index}`, kind: 'rule', type: 'rule', name: '', members: null, folder: null, level: st.Effect === 'Deny' ? 'deny' : 'rule', who: st.Principal === '*' || list(st.Principal?.AWS).includes('*') ? ['*'] : principalsOf(st), json: JSON.stringify(st, null, 2) });
  });
  for (const [id, f] of folders) {
    const p = principalOf(f.arn);
    const who = known(p) || {};
    const levels = [...f.levels];
    rows.push({
      id, kind: 'folder', type: p.type, login: p.name, arn: f.arn, subjectId: who.id || null, name: who.name || p.name, members: who.members ?? null, folder: f.folder,
      // A refusal beats every permission, as in the check itself.
      level: levels.includes('deny') ? 'deny' : levels.includes('write') ? 'write' : levels[0] || 'listing',
    });
  }
  return rows;
}

/**
 * The access after one change. `remove` is a row that goes (the one being
 * edited), `put` is `{ subject: { type, id, login }, level, folder }`; either
 * may be absent. Works on whatever was read last, so a change that met
 * somebody else's is simply made again on the new state.
 */
export function changeAccess(access, bucket, { remove = null, put = null }, org) {
  let grants = access.grants || [];
  const { doc, statements } = parsePolicy(access.policy);
  let next = statements;
  let touched = false;
  const dropGrants = (type, id) => { grants = grants.filter((g) => g.subjectType !== type || g.subjectId !== id); };
  const dropFolder = (arn, folder) => {
    touched = true;
    next = next.flatMap((st) => without(st, folderStatement(st, bucket), arn, folder));
  };
  if (remove?.kind === 'folder') dropFolder(remove.arn, remove.folder);
  else if (remove?.kind === 'grant') dropGrants(remove.type, remove.subjectId);
  if (put?.folder) {
    const arn = arnOf(org, put.subject);
    dropFolder(arn, put.folder);
    next = [...next, ...statementsFor(bucket, arn, put.folder, put.level)];
  } else if (put) {
    dropGrants(put.subject.type, put.subject.id);
    grants = [...grants, ...grantsOf(put.subject, put.level)];
  }
  const policy = !touched ? access.policy ?? null
    : next.length ? JSON.stringify({ ...(doc || { Version: '2012-10-17' }), Statement: next }, null, 2) : null;
  return { grants, policy };
}

/** What differs between two lists of rows: `[{ before, after }]`, one side `null` when the row is new or gone. */
export function changedRows(before, after) {
  const sig = (r) => JSON.stringify([r.level, r.allow, r.deny, r.kind === 'rule' ? r.json : r.name]);
  const old = new Map(before.map((r) => [r.id, r]));
  const now = new Map(after.map((r) => [r.id, r]));
  const out = [];
  for (const r of after) if (!old.has(r.id) || sig(old.get(r.id)) !== sig(r)) out.push({ before: old.get(r.id) || null, after: r });
  for (const r of before) if (!now.has(r.id)) out.push({ before: r, after: null });
  return out;
}
