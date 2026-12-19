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

/** What one statement says about folders: the objects of `folders`, or the listing of them. `null` for any other shape. */
function folderStatement(st, bucket) {
  const who = principalsOf(st);
  if (!who.length || who.includes('*') || extraKeys(st, ['Sid', 'Effect', 'Principal', 'Action', 'Resource', 'Condition'])) return null;
  const actions = list(st.Action);
  const root = `arn:aws:s3:::${bucket}`;
  const folderIn = (pattern) => {
    const m = /^([\s\S]*\/)\*$/.exec(pattern);
    return m && !isPattern(m[1]) ? m[1] : null;
  };
  if (st.Condition === undefined) {
    const folders = list(st.Resource).map((r) => (String(r).startsWith(`${root}/`) ? folderIn(String(r).slice(root.length + 1)) : null));
    const level = folderLevel(st.Effect, actions);
    if (!folders.length || folders.includes(null) || !level) return null;
    return { part: 'objects', who, folders, level, effect: st.Effect };
  }
  const prefixes = Object.keys(st.Condition).length === 1 && st.Condition.StringLike && Object.keys(st.Condition.StringLike).length === 1
    ? list(st.Condition.StringLike['s3:prefix']) : [];
  const folders = prefixes.map((p) => folderIn(String(p)));
  if (!folders.length || folders.includes(null) || !sameList(list(st.Resource), [root]) || !actions.length || !actions.every((a) => LISTING.includes(a))) return null;
  return { part: 'listing', who, folders, effect: st.Effect };
}

const entryId = (arn, folder, effect) => `${arn}|${folder}|${effect}`;
const entriesOf = (known) => known.who.flatMap((arn) => known.folders.map((folder) => ({ arn, folder, id: entryId(arn, folder, known.effect) })));

/**
 * Every statement with what it says about folders, `known: null` for a rule
 * of its own. The same reading draws the rows and takes one away, so a row
 * never stands for more than was read into it. A ban on listing is ours only
 * beside our ban on the files; alone it is somebody's rule.
 */
function readStatements(statements, bucket) {
  const read = statements.map((st) => ({ st, known: folderStatement(st, bucket) }));
  const banned = new Set(read.filter((x) => x.known?.part === 'objects').flatMap((x) => entriesOf(x.known).map((e) => e.id)));
  return read.map((x) => (x.known?.part === 'listing' && x.known.effect === 'Deny' && !entriesOf(x.known).every((e) => banned.has(e.id)) ? { ...x, known: null } : x));
}

/** The level of one person in one folder, or `null` when the actions are none of ours. */
function folderLevel(effect, actions) {
  if (effect === 'Deny') return sameList(actions, ['s3:*']) ? 'deny' : null;
  if (effect !== 'Allow') return null;
  if (sameList(actions, OBJECT_READ)) return 'read';
  return sameList(actions, OBJECT_WRITE) ? 'write' : null;
}

/** `{ type, name }` of `arn:aws:iam::<org>:user/<login>`. */
function principalOf(arn) {
  const m = /^arn:aws:iam::[^:]*:(user|group|key)\/(.+)$/.exec(String(arn));
  return m ? { type: m[1], name: m[2] } : { type: 'other', name: String(arn) };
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
function without({ st, known }, { arn, folder, effect }) {
  if (!known || known.effect !== effect || !known.who.includes(arn) || !known.folders.includes(folder)) return [st];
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
 * The rows of "Dostęp": `{ id, kind, type, subjectId, login, arn, name,
 * members, level, allow, deny, folder, effect }`. `kind` is `owner`, `grant`
 * (the whole bucket), `folder`, or `rule` (a statement of another shape, with
 * its JSON). A permission and a ban for the same folder are two rows: they
 * are two entries, and each can be taken away alone.
 */
export function accessRows(access, bucket) {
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
    rows.push({ id, kind: 'grant', type: grants[0].subjectType, subjectId: grants[0].subjectId, login: n?.login || '', arn: n?.arn || '', name: n?.name || '', members: n?.members ?? null, folder: null, ...level });
  }
  const folders = new Map();
  readStatements(parsePolicy(access.policy).statements, bucket).forEach(({ st, known: f }, index) => {
    if (f) {
      for (const { id, arn, folder } of entriesOf(f)) {
        const at = folders.get(id) || { arn, folder, effect: f.effect, levels: new Set() };
        if (f.level) at.levels.add(f.level);
        folders.set(id, at);
      }
      return;
    }
    rows.push({ id: `rule:${index}`, kind: 'rule', type: 'rule', name: '', members: null, folder: null, level: st.Effect === 'Deny' ? 'deny' : 'rule', who: st.Principal === '*' || list(st.Principal?.AWS).includes('*') ? ['*'] : principalsOf(st), json: JSON.stringify(st, null, 2) });
  });
  for (const [id, f] of folders) {
    const p = principalOf(f.arn);
    const who = (access.names || []).find((n) => n.arn === f.arn || n.inPolicy?.includes(f.arn));
    const level = f.effect === 'Deny' ? 'deny' : f.levels.has('write') ? 'write' : f.levels.has('read') ? 'read' : 'listing';
    rows.push({
      id, kind: 'folder', type: p.type, login: p.name, arn: f.arn, effect: f.effect, subjectId: who?.subjectId || null,
      name: who?.name || p.name, members: who?.members ?? null, folder: f.folder, level,
    });
  }
  return rows;
}

/** The rows that speak of `subject` in one place: those a new entry there takes the place of. */
export const rowsAt = (rows, subject, folder) => rows.filter((r) => (folder ? r.kind === 'folder' && r.folder === folder && r.type === subject.type && (r.subjectId ? r.subjectId === subject.id : r.login === subject.login)
  : r.kind === 'grant' && r.type === subject.type && r.subjectId === subject.id));

/**
 * The access after one change. `remove` are the rows that go, `put` is
 * `{ subject: { type, id, login, arn }, level, folder }`; either may be absent. Of
 * the policy only what those rows were read from is taken out; the rules a
 * person sees as rows of their own are not touched. Works on whatever was
 * read last, so a change that met somebody else's is simply made again on
 * the new state.
 */
export function changeAccess(access, bucket, { remove = [], put = null }) {
  let grants = access.grants || [];
  const { doc, statements } = parsePolicy(access.policy);
  let next = statements;
  let touched = false;
  const dropGrants = (type, id) => { grants = grants.filter((g) => g.subjectType !== type || g.subjectId !== id); };
  const dropFolder = (entry) => {
    touched = true;
    next = readStatements(next, bucket).flatMap((x) => without(x, entry));
  };
  for (const row of remove) {
    if (row.kind === 'folder') dropFolder(row);
    else if (row.kind === 'grant') dropGrants(row.type, row.subjectId);
  }
  if (put?.folder) {
    const { arn } = put.subject;
    dropFolder({ arn, folder: put.folder, effect: put.level === 'deny' ? 'Deny' : 'Allow' });
    next = [...next, ...statementsFor(bucket, arn, put.folder, put.level)];
  } else if (put) {
    // The list holds one level for one subject in the whole bucket.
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

// ---- two changes of one list ------------------------------------------------------

/**
 * Where a row stands: who, and the folder or the whole bucket. A folder is
 * written for a name in the policy, the whole bucket for an identity.
 */
export const placeOfRow = (r) => `${r.type}:${r.kind === 'folder' ? r.login : r.subjectId}|${r.folder || ''}`;
/** The same for a `put` of `changeAccess`. */
export const placeOfPut = (put) => `${put.subject.type}:${put.folder ? principalOf(put.subject.arn).name : put.subject.id}|${put.folder || ''}`;
/** The places a change touches. */
export const placesOf = (change) => new Set([...(change.remove || []).map(placeOfRow), ...(change.put ? [placeOfPut(change.put)] : [])]);
/** A change without what it would do in `places`. */
export const changeWithout = (change, places) => ({
  remove: (change.remove || []).filter((r) => !places.has(placeOfRow(r))),
  put: change.put && places.has(placeOfPut(change.put)) ? null : change.put || null,
});
export const isNoChange = (change) => !(change.remove || []).length && !change.put;

/** The rows of the access `access` holds after `change`. */
export const rowsAfter = (access, bucket, change) => accessRows({ ...access, ...changeAccess(access, bucket, change) }, bucket);

const statementsOf = (json) => (json && json.trim() ? [].concat(JSON.parse(json).Statement || []) : []);
/** A statement as one line with its keys in order, so two writings of the same rule compare equal. */
export const statementText = (statement) => JSON.stringify(statement, (k, v) => (v && typeof v === 'object' && !Array.isArray(v) ? Object.fromEntries(Object.keys(v).sort().map((key) => [key, v[key]])) : v));

/**
 * JSON rules are saved whole, so a second save replaces what somebody else
 * saved meanwhile. What that costs, rule by rule: `lost` are the other
 * person's new or changed rules the typed text does not have, `back` the
 * rules they took away that the typed text still has. `null` when the typed
 * text does not read as rules at all.
 */
export function policyLoss(base, mine, theirs) {
  let typed;
  try { typed = new Set(statementsOf(mine).map(statementText)); } catch { return null; }
  const [was, now] = [new Set(statementsOf(base).map(statementText)), statementsOf(theirs).map(statementText)];
  return {
    lost: now.filter((s) => !was.has(s) && !typed.has(s)),
    back: [...was].filter((s) => !now.includes(s) && typed.has(s)),
  };
}
