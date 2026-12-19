// ===== File: modules/s3/api.js - the questions "Magazyn danych" asks the server =====
//
// Every S3 message names its instance. `createApi(instanceId)` binds one, so
// a page can never ask about another store than the one it shows.

import { ApiBinary } from '/js/protocol/api-binary-shim.js';
import { reasonCode } from '/js/modules/s3/errors.js';

/** Changes that the server may work on longer than an ordinary answer takes. */
const SLOW = { _isRequestOptions: true, timeoutMs: 60_000 };
export const PAGE = 200;
/** How long another node may take to hear of a change. */
const CATCH_UP_MS = 15_000;

/**
 * What the node that holds a bucket has just answered about it. This page may
 * talk to another node, which hears of a change a moment later; until then the
 * answer of the change itself is what the page shows.
 */
export function createMemory(now = Date.now) {
  const told = new Map();
  const fresh = (of) => (told.get(of)?.until >= now() ? told.get(of).value : undefined);
  const keep = (of, value) => told.set(of, { value, until: now() + CATCH_UP_MS });
  return {
    learn(name, fields, answer) {
      const bucket = fields.bucket || answer.bucket?.name || fields.name;
      if (name === 'BucketDelete') for (const of of ['info', 'config', 'access']) keep(`${of}:${bucket}`, null);
      const info = {};
      if (answer.bucket?.name) {
        // The room taken is read with the list; here it would show for a moment and be gone.
        const { bytes, objects, ...rest } = answer.bucket;
        Object.assign(info, rest);
      }
      if (answer.config) {
        keep(`config:${bucket}`, answer.config);
        Object.assign(info, { versioning: answer.config.versioning, objectLock: answer.config.objectLock });
      }
      if (answer.access) keep(`access:${bucket}`, answer.access);
      if (Object.keys(info).length) keep(`info:${bucket}`, { ...fresh(`info:${bucket}`), ...info });
    },
    /** `config` or `access` of a bucket, when a change has just answered with it. */
    known: (what, bucket) => fresh(`${what}:${bucket}`) || undefined,
    forget(what, bucket) { told.delete(`${what}:${bucket}`); },
    list(buckets) {
      const out = new Map(buckets.map((b) => [b.name, b]));
      for (const of of told.keys()) {
        const value = of.startsWith('info:') ? fresh(of) : undefined;
        const name = of.slice('info:'.length);
        if (value === null) out.delete(name);
        else if (value && (out.has(name) || value.homeNode)) out.set(name, { ...out.get(name), ...value });
      }
      return [...out.values()];
    },
  };
}

export function createApi(instanceId) {
  if (!instanceId) throw new Error('s3: a request needs an instance');
  const ask = (name, fields = {}, options) => ApiBinary.action(`s3${name}Request`, { instanceId, ...fields }, options);
  const memory = createMemory();
  const readAccess = async (bucket) => (await ask('BucketAccessGet', { bucket })).access;
  return {
    instanceId,
    ask,
    buckets: async () => memory.list((await ask('BucketList')).buckets),
    shared: () => ask('SharedBucketList'),
    /** The hosts, for an administrator of the store; `null` for anybody else: the server decides who that is. */
    async hosts() {
      try {
        return (await ask('HostList')).hosts;
      } catch (err) {
        if (['role', 'not_administrator'].includes(reasonCode(err))) return null;
        throw err;
      }
    },
    overview: () => ask('InstanceOverview'),
    /** What I, a person or a key may do in a bucket. */
    rights: (bucket, subjectType = 'me', subjectId = '') => ask('BucketRights', { bucket, subjectType, subjectId }),
    config: async (bucket) => memory.known('config', bucket) || (await ask('BucketConfigGet', { bucket })).config,
    access: async (bucket) => memory.known('access', bucket) || readAccess(bucket),
    /** The access list after somebody else's change: the one of `revision` is known to be old, also when a node still gives it out. */
    async accessAfter(bucket, revision) {
      memory.forget('access', bucket);
      for (let i = 0; ; i += 1) {
        const access = await readAccess(bucket);
        if (access.revision !== revision || i >= 10) return access;
        await new Promise((r) => { setTimeout(r, 500); });
      }
    },
    objects: (bucket, fields) => ask('ObjectList', { bucket, prefix: '', view: 'current', cursor: null, limit: PAGE, ...fields }),
    versions: (bucket, key, cursor = null) => ask('ObjectVersionList', { bucket, key, cursor, limit: 100 }),
    head: async (bucket, key, versionId = null) => (await ask('ObjectHead', { bucket, key, versionId })).object,
    keys: async () => (await ask('KeyList')).keys,
    presign: async (bucket, key, fields) => ask('ObjectPresign', {
      bucket, key, operation: 'download', versionId: null, uploadId: null, partNumbers: [], contentType: null, downloadName: null, ttlSecs: 60, origin: null, ...fields,
    }),
    async slow(name, fields) {
      const answer = await ask(name, fields, SLOW);
      memory.learn(name, fields, answer);
      return answer;
    },
    /** Rights of many keys: the server takes a hundred at a time. */
    async keyRights(ids) {
      const out = { keys: new Map(), away: new Map(), incomplete: false };
      for (let i = 0; i < ids.length; i += 100) {
        const part = await ask('KeyRights', { accessKeyIds: ids.slice(i, i + 100) });
        for (const k of part.keys) out.keys.set(k.accessKeyId, k.buckets);
        for (const n of part.away) out.away.set(n.nodeId, n.name);
        out.incomplete ||= part.incomplete;
      }
      return { ...out, away: [...out.away.values()] };
    },
  };
}

/**
 * People and groups to choose from: `{ users: [{ id, login, name }], groups:
 * [{ id, login, name, members }], org }`. The directory answers only an
 * administrator of the platform; for anybody else `refused` is true and the
 * lists are empty. `org` is the organization folder rules are written for:
 * known only when the platform has exactly one.
 */
export async function readDirectory() {
  const ask = (kind) => ApiBinary.action(kind).catch(() => null);
  const [users, groups, orgs] = await Promise.all([ask('iamListUsersRequest'), ask('iamListGroupsRequest'), ask('iamListOrganizationsRequest')]);
  const byName = (a, b) => a.name.localeCompare(b.name);
  return {
    refused: !users || !groups,
    users: (users?.users || []).filter((u) => u.isActive).map((u) => ({ type: 'user', id: u.id, login: u.username, name: u.displayName?.trim() || u.username })).sort(byName),
    groups: (groups?.groups || []).map((g) => ({ type: 'group', id: g.id, login: g.name, name: g.name, members: Number(g.memberCount) })).sort(byName),
    org: orgs?.orgs?.length === 1 ? orgs.orgs[0].orgId : null,
  };
}

/** Projects the reader belongs to, `[{ id, name }]`; none when the server does not give them out. */
export async function readProjects() {
  const answer = await ApiBinary.one('projectStudioProjectsListRequest', { includeArchived: false }).catch(() => null);
  return (answer?.projects || []).map((p) => ({ id: p.projectId, name: p.name || p.projectId })).sort((a, b) => a.name.localeCompare(b.name));
}

