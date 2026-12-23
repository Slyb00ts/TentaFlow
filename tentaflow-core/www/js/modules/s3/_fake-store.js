// ===== File: modules/s3/_fake-store.js - a store that two people use at once, and the screen of one of them, for the tests =====
//
// Answers the S3 messages the way the server does (S3-7-KOMUNIKATY.md): the
// conditions of a write are checked against what is there at the moment of
// the write. A test changes the store as the other person, and reads the
// screen and the store as the first one sees them. Not a test itself.

import { window } from '../tentabus/_test-setup.js';

// What a window of the application asks the browser for, beyond the shared harness.
for (const name of ['Document', 'CSSStyleSheet', 'CSS', 'MouseEvent', 'navigator', 'location', 'history']) {
  if (window[name] !== undefined) Object.defineProperty(globalThis, name, { value: window[name], configurable: true, writable: true });
}

// Looks repeated every few seconds must not make a test wait for them.
const later = globalThis.setTimeout;
globalThis.setTimeout = (run, ms, ...args) => later(run, Math.min(ms || 0, 5), ...args);

const { ApiBinary } = await import('../../protocol/api-binary-shim.js');
const { default: S3Screen } = await import('../s3.js');
const { allowedAt } = await import('./rights.js');
const { goodName, partsLeft } = await import('./names-model.js');

export const refuse = (code, params = {}) => Object.assign(new Error(`raw ${code}`), { reason: { code, params } });
const NODE = 'n1';
const ORG = 'org-1';
const RIGHTS = ['read', 'write', 'delete', 'purge', 'protect', 'settings', 'bypass_governance', 'remove_legal_hold'];
const right = (allowed) => ({ allowed, folders: [], except: [], reason: { code: allowed ? 'owner' : 'no_grant', params: {} } });
const sum = (value) => [...JSON.stringify(value)].reduce((a, c) => (a * 31 + c.charCodeAt(0)) % 2 ** 32, 7).toString(16);

export const person = (id, name, login) => ({ userId: id, displayName: name, username: login, isActive: true });

/** The fields a bucket begins with. */
const USUAL = ['analysis-type', 'material-source', 'platform', 'operator'].map((name) => ({ name, label: null, holds: 'text', options: [] }));
/** What a node proposes to keep files with. */
const PROPOSED = { volumePath: '/srv/tentaflow-s3', bind: '0.0.0.0:9000', plainBind: null, region: 'us-east-1', tlsCertPath: null, tlsKeyPath: null, publicUrl: null, enabled: true, indexDb: null };

/**
 * `admin`: an administrator of the store; `directory`: also of the platform, who may read people and groups;
 * `assets`: what the data catalogue holds, for a person who may read it (`null`: may not).
 */
export function createStore({ admin = true, directory = true, users = [], groups = [], keys = [], nodes = null, candidates = [], templates = null, assets = null } = {}) {
  // One node unless a test needs more: `{ nodeId, name, freeBytes, volumeEncryption }`.
  const hosts = (nodes || [{ nodeId: NODE, name: 'vm-s3-1', freeBytes: 5 * 1024 ** 3 }]).map((h) => ({ online: true, enabled: true, running: true, problem: null, settings: PROPOSED, ...h }));
  const serves = (h) => h.online && h.enabled && h.running;
  const listed = ({ settings, ...h }) => ({ ...h, volumePath: settings.volumePath, buckets: [...buckets.values()].filter((b) => (b.node) === h.nodeId).map((b) => b.name) });
  const buckets = new Map();
  const log = [];
  const gates = [];
  const links = [];
  /** Nodes that wait for the keys of the store, and for how many readings of the list yet. */
  let starting = [];
  const described = [];
  /** Deletions that go on after their first answer. */
  const works = new Map();
  let clock = Date.now() - 3_600_000;
  let version = 0;

  const bucketOf = (name) => { const b = buckets.get(name); if (!b) throw refuse('no_such_bucket'); return b; };
  const readable = (b) => { if (b.broken) throw refuse('settings_unreadable', { part: 'policy' }); return b; };
  const versionsOf = (b, key) => b.files.get(key) || [];
  const entryOf = (b, key, v) => {
    const all = versionsOf(b, key);
    const last = all.find((x) => !x.marker);
    return {
      kind: v.kind || null, key, versionId: v.versionId, etag: v.etag || '', size: v.size || last?.size || 0, modifiedAtMs: v.at, latest: all[0] === v, byName: v.by, removedAtMs: null,
      protection: { known: true, untilMs: v.until ?? null, mode: v.until ? 'GOVERNANCE' : null, legalHold: v.hold === true },
      deleted: v.marker ? { byName: v.by, lastVersionId: last?.versionId || null, restorableUntilMs: null } : null,
    };
  };
  const revised = (b) => ({ ...structuredClone(b.config), cleanupRevision: sum(b.config.cleanup), tagsRevision: sum(b.config.tags), corsRevision: sum(b.config.cors), fieldsRevision: sum(b.config.fields), transferRevision: sum(b.config.transfer), namingRevision: sum(b.config.naming), keepingRevision: sum(b.config.keeping) });
  const accessOf = (b) => ({ ...structuredClone(b.access), revision: sum([b.access.grants, b.access.policy]) });
  const infoOf = (b) => ({ name: b.name, homeNode: b.node, bytes: 10, quota: { bytes: 1000, objects: null }, projectId: '', ownerName: 'Anna', template: b.template, versioning: b.config.versioning, objectLock: b.config.objectLock, used: { bytes: 10 * [...b.files.values()].flat().length, objects: [...b.files.values()].flat().length }, objects: [...b.files.values()].filter(([top]) => !top.marker).length, unreadable: b.broken, damaged: b.sent.filter((t) => t.outcome === 'mismatch').length });
  const mustBe = (asked, is, code) => { if (asked != null && asked !== is) throw refuse(code); };

  // ---- how long files stay ----
  const ownDays = (v) => (v.meta?.['keep-days'] == null ? null : Number(v.meta['keep-days']) || 0);
  /** Of a file without one of its own. */
  const KIND = 'unrecognised';
  const termOf = (keeping, kind, own) => own ?? keeping.kinds.find((k) => k.kind === kind)?.days ?? keeping.days;
  const alikeIn = (b) => [...b.files.values()].map(([top]) => top).filter((v) => !v.marker).map((v) => ({ kind: v.kind?.kind || KIND, days: ownDays(v), locked: v.hold === true || v.until > Date.now(), sealed: v.sealed === true, files: v.many || 1, bytes: v.size, oldestMs: v.at }));
  function keptOf({ config: { keeping } }, v) {
    if (!keeping || v.marker) return null;
    const own = ownDays(v);
    const kind = v.kind?.kind || KIND;
    const days = termOf(keeping, kind, own);
    return { ownDays: own, usualDays: termOf(keeping, kind, null), days, dueMs: days ? Math.max(v.at + days * 86_400_000, keeping.startsMs) : null, startsMs: store.startsMs(), archive: Boolean(keeping.archive), locked: v.hold === true, problem: null, ...v.kept };
  }

  function purge(b, { key, versionIds, bypassGovernance, dryRun, confirm, plan }) {
    const all = versionsOf(b, key);
    const chosen = all.filter((v) => !versionIds.length || versionIds.includes(v.versionId));
    const guarded = (v) => v.foreign || v.hold || (v.until > Date.now() && !bypassGovernance);
    const kept = chosen.filter((v) => !v.marker && guarded(v));
    const go = chosen.filter((v) => !v.marker && !guarded(v));
    const markers = kept.length ? [] : chosen.filter((v) => v.marker);
    const now = sum([chosen.map((v) => v.versionId), kept.map((v) => v.versionId)]);
    mustBe(plan, now, 'plan_changed');
    if (!dryRun) {
      if (confirm !== key.slice(key.lastIndexOf('/') + 1)) throw refuse('confirm_required');
      const left = all.filter((v) => !go.includes(v) && !markers.includes(v));
      if (left.length) b.files.set(key, left); else b.files.delete(key);
    }
    return { done: true, removed: go.length, markers: markers.length, keptTotal: kept.length, plan: now, work: null, kept: kept.map((v) => ({ versionId: v.versionId, reason: v.foreign ? { code: 'access_denied', params: {} } : v.hold ? { code: 'legal_hold', params: {} } : { code: 'retention', params: { mode: 'GOVERNANCE', until_ms: String(v.until) } } })) };
  }

  const answers = {
    authMeRequest: () => ({ userId: new Uint8Array(16), username: 'anna', role: directory ? 'admin' : 'user', orgId: ORG, orgPermissions: assets ? ['compliance.catalog.read'] : [] }),
    governanceRequest: ({ orgId, action, fields }) => ({ orgId, result: action === 'SourceAssets'
      ? { Assets: { rows: assets.filter((a) => a.namespaceId === fields.namespaceId && fields.nativeIds.includes(a.nativeId)), incomplete: false } }
      : { Asset: { versions: assets.find((a) => a.assetId === fields.assetId).versions } } }),
    projectStudioProjectsListRequest: () => ({ projects: [] }),
    iamListUsersRequest: () => { if (!directory) throw refuse('role'); return { users: users.map((u) => ({ id: u.userId, ...u })) }; },
    iamListGroupsRequest: () => { if (!directory) throw refuse('role'); return { groups }; },
    s3HostListRequest: () => { if (!admin) throw refuse('not_administrator'); starting = starting.filter((s) => { if (s.left > 0) { s.left -= 1; return true; } Object.assign(s.host, { running: true, problem: null }); return false; }); return { hosts: hosts.map(listed), candidates, manage: directory }; },
    s3NodeCheckRequest({ settings }, { targetNodeId }) {
      const checked = settings || hosts.find((h) => h.nodeId === targetNodeId)?.settings || PROPOSED;
      return { nodeId: targetNodeId, settings: checked, indexDbs: store.indexDbs, folderExists: false, freeBytes: 6 * 1024 ** 4, totalBytes: 7 * 1024 ** 4, problem: store.wrongWith(checked, targetNodeId) };
    },
    s3NodeSettingsSetRequest({ settings }, { targetNodeId }) {
      const wrong = store.wrongWith(settings, targetNodeId);
      if (wrong) throw refuse(wrong.code, wrong.params);
      const at = candidates.findIndex((n) => n.nodeId === targetNodeId);
      if (at >= 0) hosts.push({ ...candidates.splice(at, 1)[0], online: true, enabled: true, freeBytes: 6 * 1024 ** 4, totalBytes: 7 * 1024 ** 4 });
      const h = Object.assign(hosts.find((x) => x.nodeId === targetNodeId), { settings, running: true, problem: null });
      if (at < 0 || !store.slowStart) return { running: true, error: null, problem: null };
      const problem = { code: 'keys_pending', params: { node: hosts[0].name } };
      starting.push({ host: Object.assign(h, { running: false, problem }), left: store.slowStart });
      return { running: false, error: null, problem };
    },
    s3HostSwitchRequest({ on }, { targetNodeId }) {
      const problem = on ? store.wrongWith(PROPOSED, targetNodeId) : null;
      Object.assign(hosts.find((h) => h.nodeId === targetNodeId), { enabled: on, running: on && !problem, problem });
      return { running: on && !problem, problem };
    },
    s3InstanceOverviewRequest: () => ({ addresses: hosts.map((h, i) => ({ nodeId: h.nodeId, name: h.name, url: i ? `https://${h.name}.example:9000` : 'https://s3.example:9000', running: serves(h), region: 'us-east-1' })), pathStyle: true, administers: admin }),
    s3NodeStatusRequest: () => ({ unreadableSettings: [...buckets.values()].filter((b) => b.broken).map((b) => ({ bucket: b.name })) }),
    s3SpaceTemplateListRequest: () => ({ templates: templates || [{ id: 'other', quotaBytes: null }] }),
    s3SpaceCreateRequest({ spec }) {
      if (buckets.has(spec.name)) throw refuse('bucket_exists', { bucket: spec.name });
      const grants = spec.groupId ? ['read', 'write'].map((action) => ({ subjectType: 'group', subjectId: spec.groupId, action, effect: 'allow' })) : [];
      const b = Object.assign(store.bucket(spec.name, { grants }), { template: spec.template });
      b.access.owner = 'user:00000000-0000-0000-0000-000000000000';
      return { bucket: infoOf(b) };
    },
    iamCreateGroupRequest({ name }) {
      if (groups.some((g) => g.name === name)) throw refuse('group_exists');
      groups.push({ id: `g-${name}`, name, memberCount: 0 });
      return { groupId: `g-${name}` };
    },
    addonPermissionMatrixRequest: () => ({ rows: structuredClone(store.appRights), defaults: [] }),
    addonPermissionSetRequest({ addonId, ...row }) { store.appRights.push(row); return {}; },
    addonVisibilityListRequest: () => ({ rows: groups.map((g) => ({ groupId: g.id, groupName: g.name, visible: store.seenBy.has(g.id) })) }),
    addonVisibilitySetRequest({ groupId, visible }) { if (visible) store.seenBy.add(groupId); else store.seenBy.delete(groupId); return {}; },
    s3BucketListRequest: () => ({ buckets: admin ? [...buckets.values()].map(infoOf) : [], away: [] }),
    s3SharedBucketListRequest: () => ({ buckets: [...buckets.values()].map((b) => {
      const { quota, used, projectId, bytes, objects, ...shown } = infoOf(b);
      return { ...shown, read: b.rights.read, write: b.rights.write, admin: b.rights.settings.allowed ? { quota, used, projectId } : null };
    }), away: [], incomplete: false }),
    s3BucketRightsRequest: ({ bucket }) => { const b = readable(bucketOf(bucket)); return { usable: true, rights: Object.entries(b.rights).map(([action, r]) => ({ action, ...r })), naming: b.config.naming.enabled ? structuredClone(b.config.naming) : null }; },
    s3BucketConfigGetRequest: ({ bucket }) => ({ config: revised(bucketOf(bucket)) }),
    s3BucketSecurityGetRequest: () => ({ security: { encryption: 'none', policyIsPublic: false, effectivePublicAccessBlock: {} } }),
    s3BucketEventsGetRequest: () => ({ events: null }),
    s3BucketAccessGetRequest: ({ bucket }) => ({ access: accessOf(readable(bucketOf(bucket))) }),
    s3BucketAccessSetRequest({ bucket, revision, grants, policy }) {
      const b = bucketOf(bucket);
      mustBe(revision, accessOf(b).revision, 'access_changed');
      Object.assign(b.access, { grants, policy });
      return { bucket, access: accessOf(b) };
    },
    s3BucketPolicySetRequest({ bucket, policy, onlyIfUnreadable }) {
      const b = bucketOf(bucket);
      if (onlyIfUnreadable && !b.broken) throw refuse('policy_readable');
      b.broken = false;
      b.access.policy = policy;
      return { bucket };
    },
    s3AclListRequest: ({ bucket }) => ({ grants: structuredClone(bucketOf(bucket).access.grants) }),
    s3BucketCleanupSetRequest({ bucket, rules, revision }) {
      const b = bucketOf(bucket);
      mustBe(revision, revised(b).cleanupRevision, 'cleanup_changed');
      b.config.cleanup = structuredClone(rules);
      return { bucket, config: revised(b) };
    },
    s3BucketTagsSetRequest({ bucket, tags, revision }) {
      const b = bucketOf(bucket);
      mustBe(revision, revised(b).tagsRevision, 'tags_changed');
      b.config.tags = structuredClone(tags);
      return { bucket, config: revised(b) };
    },
    s3BucketCorsSetRequest({ bucket, rules, revision }) {
      const b = bucketOf(bucket);
      mustBe(revision, revised(b).corsRevision, 'cors_changed');
      b.config.cors = structuredClone(rules);
      return { bucket, config: revised(b) };
    },
    s3BucketFieldsSetRequest({ bucket, fields, revision }) {
      const b = bucketOf(bucket);
      mustBe(revision, revised(b).fieldsRevision, 'fields_changed');
      b.config.fields = structuredClone(fields);
      return { bucket, config: revised(b) };
    },
    s3BucketTransferSetRequest({ bucket, transfer, revision }) {
      const b = bucketOf(bucket);
      mustBe(revision, revised(b).transferRevision, 'transfer_changed');
      b.config.transfer = structuredClone(transfer);
      return { bucket, config: revised(b) };
    },
    s3BucketNamingSetRequest({ bucket, naming, revision }) {
      const b = bucketOf(bucket);
      mustBe(revision, revised(b).namingRevision, 'naming_changed');
      b.config.naming = structuredClone(naming);
      return { bucket, config: revised(b) };
    },
    s3BucketKeepingGetRequest({ bucket, count }) {
      const b = bucketOf(bucket);
      return { bucket, files: count ? alikeIn(b) : [], startsMs: store.startsMs(), progress: b.progress };
    },
    s3BucketKeepingSetRequest({ bucket, keeping, understood, revision }) {
      const b = bucketOf(bucket);
      const to = keeping.archive && buckets.get(keeping.archive);
      if (keeping.archive && to?.config.versioning !== 'enabled') throw refuse(to ? 'archive_unversioned' : 'archive_gone');
      const removed = keeping.archive ? 0 : alikeIn(b).filter((f) => termOf(keeping, f.kind, f.days)).reduce((n, f) => n + f.files, 0);
      if (removed && !understood) throw refuse('keeping_removes', { count: String(removed) });
      mustBe(revision, revised(b).keepingRevision, 'keeping_changed');
      b.config.keeping = { ...structuredClone(keeping), startsMs: store.startsMs() };
      return { bucket, config: revised(b) };
    },
    s3TransferListRequest({ bucket, text, refused, before, limit }) {
      const { sent, checking } = bucketOf(bucket);
      const lines = sent.filter((t) => (!refused || ['mismatch', 'missing'].includes(t.outcome)) && (before == null || t.id < before)).sort((a, b) => b.id - a.id);
      const read = lines.slice(0, store.linesAtOnce);
      const found = read.filter((t) => !text || `${t.key} ${t.sourceId || ''}`.toLowerCase().includes(text.toLowerCase()));
      const next = found.length > limit ? found[limit - 1].id : lines.length > read.length ? read.at(-1).id : null;
      return { transfers: found.slice(0, limit), next, checking: before == null && !refused && !text ? checking : [] };
    },
    s3OccupancyRequest({ disk, bucket }, { targetNodeId } = {}) {
      const of = disk ? targetNodeId || NODE : bucket ? bucketOf(bucket).name : 'all';
      return { days: [], room: null, outlook: { state: 'early', fromMs: Date.now() + 14 * 86_400_000 }, away: [], ...store.held.get(of) };
    },
    s3SpareListRequest({ disk, bucket }, { targetNodeId } = {}) {
      return { spare: store.spare.get(disk ? targetNodeId || NODE : bucket || 'all') || [], away: [] };
    },
    s3BucketSumsRequest({ bucket, run }) {
      const { sums } = bucketOf(bucket);
      if (run != null) sums.running = run;
      return { bucket, ...sums };
    },
    s3SubjectFindRequest: ({ text }) => {
      if (text.length < 2) throw refuse('invalid', { field: 'name' });
      const all = [...users.map((u) => ({ subjectType: 'user', subjectId: u.userId, name: u.displayName, login: u.username, members: null, arn: `arn:aws:iam::${ORG}:user/${u.username}` })),
        ...groups.map((g) => ({ subjectType: 'group', subjectId: g.id, name: g.name, login: g.name, members: g.memberCount, arn: `arn:aws:iam::${ORG}:group/${g.name}` }))];
      return { subjects: all.filter((s) => `${s.name} ${s.login}`.toLowerCase().includes(text.toLowerCase())), more: false };
    },
    s3ObjectListRequest({ bucket, prefix, view }) {
      const b = readable(bucketOf(bucket));
      if (!allowedAt(b.rights.read, prefix)) throw refuse('access_denied');
      const folders = new Set();
      const objects = [];
      for (const [key, [top]] of [...b.files].sort()) {
        if (!key.startsWith(prefix) || (top.marker && view !== 'latest')) continue;
        const at = key.indexOf('/', prefix.lastIndexOf('/') + 1);
        if (at >= 0) folders.add(key.slice(0, at + 1)); else objects.push(entryOf(b, key, top));
      }
      return { folders: [...folders], objects, nextCursor: null };
    },
    s3ObjectHeadRequest({ bucket, key, versionId, sourceVersion }) {
      const b = readable(bucketOf(bucket));
      if (!allowedAt(b.rights.read, key)) throw refuse('access_denied');
      const all = versionsOf(b, key);
      const v = sourceVersion ? all.find((x) => x.write === sourceVersion) : versionId ? all.find((x) => x.versionId === versionId) : all[0];
      if (!v) throw refuse(versionId || sourceVersion ? 'no_such_version' : 'no_such_key');
      if (b.currentOnly && v !== all[0]) throw refuse('access_denied');
      // Of a deleted file only its versions are left, for whoever may list them.
      if (v.marker && b.versionsHidden) throw refuse('object_deleted');
      return { object: { entry: entryOf(b, key, v), contentType: 'text/plain', tags: structuredClone(v.tags), metadata: Object.entries(v.meta || {}).map(([name, value]) => ({ name, value })), fields: structuredClone(b.config.fields), sha256: v.sha256 || null, checksumHex: '', encryption: null, expiresAtMs: v.expires || null, keeping: v === all[0] ? keptOf(b, v) : null,
        catalogue: v.marker ? null : { bucketId: `id-${bucket}`, nativeId: `${v.object}/${key}`, sourceVersion: v.write } } };
    },
    s3ObjectOpenableRequest({ bucketId, key, sourceVersions }) {
      // The real codec refuses the whole request over one entry that is no text.
      const odd = sourceVersions.findIndex((write) => typeof write !== 'string');
      if (odd >= 0) throw new Error(`invalid ObjectOpenableRequest: ObjectOpenableRequest.source_versions.${odd}: expected a string, found null`);
      const b = [...buckets.values()].find((x) => bucketId === `id-${x.name}`);
      const all = b && allowedAt(b.rights.read, key) ? versionsOf(b, key) : [];
      const open = sourceVersions.filter((write) => all.some((v, i) => v.write === write && !(b.currentOnly && i)));
      return { instanceId: open.length ? 'i1' : '', bucket: open.length ? b.name : '', sourceVersions: open };
    },
    s3ObjectVersionListRequest({ bucket, key, cursor, limit }) {
      const b = readable(bucketOf(bucket));
      if (b.versionsHidden) throw refuse('access_denied');
      const all = versionsOf(b, key);
      const from = Number(cursor || 0);
      return { versions: all.slice(from, from + limit).map((v) => entryOf(b, key, v)), nextCursor: all.length > from + limit ? String(from + limit) : null };
    },
    s3ObjectPresignRequest({ bucket, key, operation, versionId, ttlSecs, onlyNew, expectedEtag }) {
      const { naming } = bucketOf(bucket).config;
      const { left } = partsLeft(naming, key.slice(0, key.lastIndexOf('/') + 1));
      if (operation === 'upload' && left.length) throw refuse('name_refused', { name: key, part: left[0].label, values: left[0].values.join(', '), example: goodName(naming.parts) });
      const url = `https://s3.example:9000/${bucket}/${key}?op=${operation}${versionId ? `&versionId=${versionId}` : ''}`;
      links.push(url);
      return { links: [{ url, method: operation === 'upload' ? 'PUT' : 'GET', headers: [...(onlyNew ? [{ name: 'If-None-Match', value: '*' }] : []), ...(expectedEtag ? [{ name: 'If-Match', value: expectedEtag }] : [])], partNumber: 0 }], expiresAtMs: Date.now() + ttlSecs * 1000 };
    },
    s3ObjectDeleteRequest({ bucket, keys: names, permanent, expected }) {
      const b = bucketOf(bucket);
      const results = names.map((key) => {
        const [top] = versionsOf(b, key);
        const want = expected?.find((e) => e.key === key);
        if (want && (want.versionId !== top?.versionId || want.etag !== top?.etag)) return { key, error: { code: 'object_changed', params: {} } };
        if (b.config.versioning === 'enabled') mark(bucket, key, 'me'); else if (permanent) b.files.delete(key); else return { key, error: { code: 'delete_is_permanent', params: {} } };
        return { key, error: null };
      });
      return { results };
    },
    s3ObjectPurgeRequest({ bucket, ...asked }) {
      const answer = purge(bucketOf(bucket), asked);
      if (asked.dryRun || !store.slowPurge) return answer;
      // A server that was started again has forgotten what it was doing.
      if (store.slowPurge !== 'forgotten') works.set('w1', answer);
      return { ...answer, done: false, removed: 0, work: 'w1' };
    },
    s3ObjectPurgeStatusRequest({ work }) {
      if (store.slowPurge === 'refused') throw refuse('plan_changed');
      if (!works.has(work)) throw refuse('work_unknown');
      return works.get(work);
    },
    s3ObjectTagsSetRequest({ bucket, key, versionId, expectedEtag, tags }) {
      const v = versionsOf(bucketOf(bucket), key).find((x) => x.versionId === versionId);
      if (!v) throw refuse('no_such_version');
      mustBe(expectedEtag, v.etag, 'object_changed');
      v.tags = structuredClone(tags);
      return {};
    },
    s3ObjectDescribeRequest({ bucket, key, versionId, expectedEtag, set }) {
      const v = versionsOf(bucketOf(bucket), key).find((x) => x.versionId === versionId);
      if (!v) throw refuse('no_such_version');
      mustBe(expectedEtag, v.etag, 'object_changed');
      describe(v, key, set, 'Anna');
      return { bucket, key, versionId };
    },
    s3ObjectDescribedRequest: ({ key }) => ({ changes: described.filter((c) => c.key === key).reverse() }),
    /** Every condition the screen can ask for, the newest first, `limit` at a time; `after` is where the answer before ended. */
    s3ObjectSearchRequest({ query, limit, after }) {
      const within = (value, wanted) => (wanted.endsWith('*') ? value.toLowerCase().startsWith(wanted.slice(0, -1).toLowerCase()) : value.toLowerCase() === wanted.toLowerCase());
      const may = [...buckets.values()].filter((b) => (!query.bucket || b.name === query.bucket) && b.rights.read.allowed);
      const found = may.flatMap((b) => [...b.files].flatMap(([key, all]) => all.filter((v, i) => !v.marker && (query.versions || !i)
        && (!query.name || key.toLowerCase().includes(query.name.toLowerCase())) && (!query.kind || v.kind?.kind === query.kind)
        && (query.fromMs == null || v.at >= query.fromMs) && (query.toMs == null || v.at < query.toMs) && (query.minSize == null || v.size >= query.minSize) && (query.maxSize == null || v.size <= query.maxSize)
        && query.fields.every((f) => within(v.meta?.[f.name] || '', f.value)))
        .map((v) => ({ bucket: b.name, key, versionId: v.versionId, latest: all[0] === v, size: v.size, modifiedAtMs: v.at, kind: v.kind || null, metadata: Object.entries(v.meta || {}).map(([name, value]) => ({ name, value })) })))).sort((a, b) => b.modifiedAtMs - a.modifiedAtMs);
      const from = Number(after || 0);
      const fields = [...new Map(may.flatMap((b) => b.config.fields).map((f) => [f.name, f])).values()];
      return { files: found.slice(from, from + limit), next: found.length > from + limit ? String(from + limit) : null, fields: structuredClone(fields), indexing: false, away: [], incomplete: false, ...store.searchSays };
    },
    s3KeyListRequest: () => ({ keys: structuredClone(keys) }),
    s3KeyRightsRequest: ({ accessKeyIds }) => ({ keys: accessKeyIds.map((id) => ({ accessKeyId: id, buckets: keys.find((k) => k.accessKeyId === id)?.can || [], lastUsedAtMs: null })), away: [], incomplete: false }),
    s3KeyCreateRequest: ({ spec }) => ({ key: { accessKeyId: 'TFNEWKEY0001', name: spec.name, kind: spec.kind, status: 'active', lastUsedAtMs: null }, secret: 'top-secret' }),
  };

  /** A request, answered on arrival; a gate keeps the answer on its way. */
  async function dispatch(kind, payload = {}, options = {}) {
    log.push([kind, structuredClone(payload), options.targetNodeId]);
    const gate = gates.find((g) => g.kind === kind && !g.taken);
    if (!answers[kind]) throw new Error(`the fake store has no ${kind}`);
    let answer; let refusal = gate?.reason ? Object.assign(new Error('raw'), { reason: gate.reason }) : null;
    if (!refusal) try { answer = structuredClone(answers[kind](payload, options)); } catch (err) { refusal = err; }
    if (gate) { gate.taken = true; await gate.wait; }
    if (refusal) throw refusal;
    return answer;
  }
  ApiBinary.action = dispatch;
  ApiBinary.one = dispatch;
  ApiBinary.list = async () => [{ packageId: 's3', addonId: 'i1', title: 'Magazyn danych', enabled: true }];

  const tick = () => { clock += 1000; return clock; };
  /** A new content under a name, sent by somebody. */
  function put(bucket, key, content, { by = 'Ewa Lis', tags = [], ...more } = {}) {
    const b = bucketOf(bucket);
    version += 1;
    const keeps = b.config.versioning === 'enabled';
    const [top] = versionsOf(b, key);
    // An object lives from its first write to its deletion; each write has an id of its own.
    const object = top && !top.marker ? top.object : `o${version}`;
    const v = { versionId: keeps ? `v${version}` : 'null', object, write: `w${version}`, etag: sum(content), size: content.length, at: tick(), by, tags, ...more };
    b.files.set(key, [v, ...(keeps ? versionsOf(b, key) : [])]);
    return v;
  }
  function mark(bucket, key, by = 'Ewa Lis') {
    const b = bucketOf(bucket);
    version += 1;
    b.files.set(key, [{ versionId: `v${version}`, marker: true, at: tick(), by }, ...versionsOf(b, key)]);
  }
  /** A change of the description of a version, as a program or the console makes it. */
  function describe(v, key, set, by) {
    v.meta ||= {};
    for (const { name, value } of set) {
      const old = v.meta[name] ?? null;
      if (value == null) delete v.meta[name]; else v.meta[name] = value;
      if (old !== value) described.push({ key, atMs: clock, by: 'user:u0', byName: by, versionId: v.versionId, name, old, new: value });
    }
    tick();
  }
  const store = {
    /** The databases a node offers for its list of files, and what a search says beside the files. */
    indexDbs: [], searchSays: {}, describe,
    /** What groups may do in the application, and those chosen to see it (nobody: everybody does). */
    appRights: [], seenBy: new Set(),
    log, links, keys, hosts, put, mark, slowPurge: false,
    /** A further node starts by itself only after the list was read so many times. */
    slowStart: 0,
    /** So many lines of the files sent are read for one question. */
    linesAtOnce: 200_000,
    /** What a node, a bucket or `all` held, and what of it could go. */
    held: new Map(), spare: new Map(),
    /** When the first file may go, of a time set now. */
    startsMs: () => Math.ceil((Date.now() + 86_400_000) / 3_600_000) * 3_600_000,
    /** What a node finds wrong with settings, `{ code, params }`; nothing unless a test says so. */
    wrongWith: () => null,
    /** One write through the S3 address, under its conditions; the code of a refusal, or nothing. */
    receive(bucket, key, content, headers) {
      const [top] = versionsOf(bucketOf(bucket), key);
      const there = top && !top.marker ? top : null;
      if (headers['If-None-Match'] === '*' && there) return 'PreconditionFailed';
      if (headers['If-Match'] && headers['If-Match'] !== there?.etag) return there ? 'PreconditionFailed' : 'NoSuchKey';
      put(bucket, key, content, { by: 'Anna' });
      return '';
    },
    /** Keeps the bytes of files on their way until the function it answers is called. */
    holdBytes() {
      let release;
      sending.wait = new Promise((resolve) => { release = resolve; });
      return async () => { release(); await quiet(); };
    },
    bucket(name, { versioning = 'off', cleanup = [], rights = {}, grants = [], names = [], broken = false, node = NODE, fields = USUAL } = {}) {
      const b = {
        name, broken, node, template: 'other', files: new Map(),
        /** The journal of files sent here, those being put together, and older files without a checksum. */
        sent: [], checking: [], sums: { files: 0, bytes: 0, running: false },
        config: { versioning, objectLock: false, defaultRetention: null, cleanup, tags: [], systemTags: [], cors: [], complianceArchive: false, fields: structuredClone(fields), transfer: { checksumRequired: false, refuseSameContent: false }, naming: { enabled: false, parts: [] }, keeping: null },
        /** How the files went whose time was over. */
        progress: null,
        access: { owner: 'user:u0', ownerName: 'Anna', names, grants, policy: null },
        rights: { ...Object.fromEntries(RIGHTS.map((r) => [r, right(true)])), ...rights },
      };
      buckets.set(name, b);
      return b;
    },
    files: (bucket, key) => versionsOf(bucketOf(bucket), key),
    /** Keeps the next answer to `kind` on its way until `release()`. */
    hold(kind) {
      const gate = { kind, taken: false };
      gate.wait = new Promise((resolve) => { gate.release = async () => { resolve(); await quiet(); }; });
      gates.push(gate);
      return gate;
    },
    /** Refuses the next question of that kind, and does nothing of it. */
    refuseNext(kind, reason) { gates.push({ kind, reason, taken: false, wait: null }); },
    asked: (kind) => log.filter(([k]) => k === kind).map(([, p]) => p),
    /** The nodes the questions of that kind were sent to. */
    askedOf: (kind) => log.filter(([k]) => k === kind).map(([, , node]) => node),
  };
  Object.assign(sending, { store, wait: null });
  return store;
}

/** The browser's request of a transfer, answered by the fake storage with the conditions of the link. */
globalThis.XMLHttpRequest = class {
  upload = {};
  headers = {};
  open(method, url) { this.url = new URL(url); }
  setRequestHeader(name, value) { this.headers[name] = value; }
  getResponseHeader() { return null; }
  abort() { this.onabort?.(); }
  async send(body) {
    const [, bucket, ...key] = decodeURIComponent(this.url.pathname).split('/');
    const content = await body.text();
    await sending.wait;
    const refused = sending.store.receive(bucket, key.join('/'), content, this.headers);
    Object.assign(this, { status: refused ? 412 : 200, responseText: refused ? `<Error><Code>${refused}</Code></Error>` : '' });
    this.onload();
  }
};
const sending = { store: null, wait: null };

export { right };

// ---- the screen ----

/** Long enough for everything that waits for nothing but the store. */
export const quiet = async (turns = 12) => { for (let i = 0; i < turns; i += 1) await new Promise((r) => { later(r, 1); }); };

/** The short messages the screen has shown, the last one last. */
export const toasts = [];
new window.MutationObserver((changes) => {
  for (const n of changes.flatMap((c) => [...c.addedNodes])) if (n.classList?.contains('toast')) toasts.push(n.textContent);
}).observe(document.body, { childList: true, subtree: true });

// A link the page opens in a tab of its own: kept here, never followed.
export const opened = [];
window.HTMLAnchorElement.prototype.click = function click() { opened.push(this.href); };

/** Leaves the screen and its windows; what they repeat every few seconds ends with them. */
export function closeScreen() {
  S3Screen.unmount();
  for (const w of document.querySelectorAll('tf-window')) w.remove();
}

const main = document.createElement('main');
document.body.append(main);

export async function openScreen(params) {
  closeScreen();
  toasts.length = 0;
  main.innerHTML = S3Screen.render();
  await S3Screen.mount({ instance: 'i1', ...params });
  await quiet();
}

/** The reading every few seconds, now. */
export async function refresh() {
  document.dispatchEvent(new Event('visibilitychange'));
  await quiet();
}

const root = () => document.getElementById('s3-root');
/** The window on top, if any. */
export const top = () => [...document.querySelectorAll('.s3-window')].at(-1) || null;
export const role = (name) => (top() || root()).querySelector(`[data-role="${name}"]`);
const all = (el) => [...el.querySelectorAll('*')].filter((n) => !n.closest('[hidden]'));
/** What the page or the top window says, also in the labels of its components. */
export function said(el = top() || root()) {
  const texts = all(el).flatMap((n) => [...[...n.childNodes].filter((c) => c.nodeType === 3).map((c) => c.textContent), ...['label', 'hint', 'title', 'message', 'value', 'placeholder'].map((a) => n.getAttribute(a) || '')]);
  const cells = [...el.querySelectorAll('tf-table')].map((t) => t.shadowRoot?.textContent || '');
  return [...texts, ...cells].join(' ').replace(/\s+/g, ' ').trim();
}
export const page = () => said(root());
const press = (el) => el.dispatchEvent(new MouseEvent('click', { bubbles: true, composed: true, cancelable: true }));

export const button = (act, where = top() || root()) => [...where.querySelectorAll(`[data-act="${act}"]`)].find((b) => !b.closest('[hidden]')) || null;
/** Presses a button; a missing or a switched off one fails the test. */
export async function click(act, where) {
  const b = button(act, where);
  if (!b) throw new Error(`no button "${act}" in: ${said(where)}`);
  if (b.hasAttribute('disabled')) throw new Error(`button "${act}" is off in: ${said(where)}`);
  press(b);
  await quiet();
}
/** Opens another view by a link, as any link of the page does. */
export async function go(query) {
  const a = document.createElement('a');
  a.setAttribute('href', `#/s3?instance=i1&${query}`);
  root().append(a);
  press(a);
  a.remove();
  await quiet();
}
/** Opens a row of the list by the text in it. */
export async function openRow(table, text) {
  const links = [...root().querySelector(`[data-role="${table}"]`).shadowRoot.querySelectorAll('[data-open], a')];
  const link = links.find((l) => l.closest('tr').textContent.includes(text));
  if (!link) throw new Error(`no row with "${text}"`);
  press(link);
  await quiet();
}
export async function type(name, text) {
  const el = typeof name === 'string' ? role(name) : name;
  const field = el.querySelector('input, textarea') || el;
  field.value = text;
  field.dispatchEvent(new Event('input', { bubbles: true }));
  field.dispatchEvent(new Event('change', { bubbles: true }));
  await quiet(2);
}
/** Looks for `text` in a field that finds people and groups and takes the one called `label`; answers what was offered. */
export async function find(name, text, label) {
  const box = role(name);
  await type(name, text);
  await quiet();
  const offered = box.options.map((o) => [o.label, o.description]);
  const at = box.options.findIndex((o) => o.label === label);
  if (at < 0) throw new Error(`"${label}" is not offered in: ${JSON.stringify(offered)}`);
  box.querySelectorAll('[role="option"]')[at].dispatchEvent(new MouseEvent('mousedown', { bubbles: true, cancelable: true }));
  await quiet();
  return offered;
}
/** Picks files to send, `{ name: content }`. */
export async function send(files) {
  const list = Object.entries(files).map(([name, content]) => new File([content], name, { type: 'text/plain' }));
  role('picker').dispatchEvent(new CustomEvent('change', { bubbles: true, detail: { files: list } }));
  await quiet();
}
/** Chooses a value of a select, a strip or a group of choices. */
export async function choose(name, value) {
  const el = typeof name === 'string' ? role(name) : name;
  el.value = value;
  el.dispatchEvent(new CustomEvent('change', { bubbles: true, detail: { value } }));
  await quiet(2);
}
