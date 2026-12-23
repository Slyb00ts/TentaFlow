// ===== File: modules/s3/api.js - the questions "Magazyn danych" asks the server =====
//
// Every S3 message of these screens names its instance. `createApi(instanceId)`
// binds one, so a page can never ask about another store than the one it shows.
// The data catalogue knows only the id of a bucket, and asks through `openable`.

import { ApiBinary } from '/js/protocol/api-binary-shim.js';
import { reasonCode } from '/js/modules/s3/errors.js';
import { groupName } from '/js/lib/ready-roles.js';

/** Changes that the server may work on longer than an ordinary answer takes. */
const SLOW = { _isRequestOptions: true, timeoutMs: 60_000 };
export const PAGE = 200;
/** How long another node may take to hear of a change. */
const CATCH_UP_MS = 15_000;

/** The bucket that keeps the store's journal; it has a screen of its own and is nobody's place for files. */
export const isJournal = (name) => name.startsWith('tentaflow-audit-');

/**
 * What a change has just answered about buckets. The list comes from the node
 * this page talks to, which hears of a change a moment later; until then the
 * answer of the change stands in the list. It is for the list alone: what is
 * shown to be changed (settings, access) is always read from the bucket's node.
 */
export function createMemory(now = Date.now) {
  const told = new Map();
  const fresh = (name) => (told.get(name)?.until >= now() ? told.get(name).value : undefined);
  const keep = (name, value) => told.set(name, { value, until: now() + CATCH_UP_MS });
  return {
    learn(name, fields, answer) {
      const bucket = fields.bucket || answer.bucket?.name || fields.name;
      if (name === 'BucketDelete') keep(bucket, null);
      const info = {};
      if (answer.bucket?.name) {
        // The room taken is read with the list; here it would show for a moment and be gone.
        const { bytes, objects, used, ...rest } = answer.bucket;
        Object.assign(info, rest);
      }
      if (answer.config) Object.assign(info, { versioning: answer.config.versioning, objectLock: answer.config.objectLock });
      if (Object.keys(info).length) keep(bucket, { ...fresh(bucket), ...info });
    },
    list(buckets) {
      const out = new Map(buckets.map((b) => [b.name, b]));
      for (const name of told.keys()) {
        const value = fresh(name);
        if (value === null) out.delete(name);
        else if (value && (out.has(name) || value.homeNode)) out.set(name, { ...out.get(name), ...value });
      }
      return [...out.values()];
    },
  };
}

/**
 * The versions of a file that open for me now, each with its place on these screens. `writes` are their
 * `sourceVersion`s in the data catalogue. The store checks what it checks when one is opened; a version that is not
 * in the answer does not open, and why is not told.
 */
export async function openable(bucketId, key, writes) {
  const open = new Map();
  for (let i = 0; i < writes.length; i += 100) {
    const { instanceId, bucket, sourceVersions } = await ApiBinary.action('s3ObjectOpenableRequest', { bucketId, key, sourceVersions: writes.slice(i, i + 100) });
    for (const write of sourceVersions) open.set(write, { instance: instanceId, bucket, key, write });
  }
  return open;
}

export function createApi(instanceId) {
  if (!instanceId) throw new Error('s3: a request needs an instance');
  const send = (name, fields = {}, options) => ApiBinary.action(`s3${name}Request`, { instanceId, ...fields }, options);
  /** A question that changes nothing. Without an answer nothing is in doubt, as it is after a change. */
  async function ask(...question) {
    try {
      return await send(...question);
    } catch (err) {
      if (err?.reason?.params?.outcome) {
        const { outcome, ...params } = err.reason.params;
        err.reason = { ...err.reason, params };
      }
      throw err;
    }
  }
  const memory = createMemory();
  return {
    instanceId,
    ask,
    /** `{ buckets, away }` for an administrator of the store. */
    async bucketList() {
      const { buckets, away = [] } = await ask('BucketList');
      return { buckets: memory.list(buckets).filter((b) => !isJournal(b.name)), away };
    },
    /** The same, with the rights, for anybody else. Who administers a bucket is told its limit, project and the room it takes. */
    async shared() {
      const answer = await ask('SharedBucketList');
      return { ...answer, buckets: answer.buckets.filter((b) => !isJournal(b.name)).map(({ admin, ...b }) => ({ ...b, ...admin })) };
    },
    /** The buckets I may use, whichever of the two lists answers me. */
    async buckets(admin) { return (await (admin ? this.bucketList() : this.shared())).buckets; },
    /**
     * `{ hosts, candidates, manage }`: the nodes that keep files, those that could, and whether I may turn them on and
     * off. For an administrator of the store; `null` for anybody else: the server decides who that is.
     */
    async hosts() {
      try {
        const { hosts, candidates = [], manage = false } = await ask('HostList');
        return { hosts, candidates, manage };
      } catch (err) {
        if (['role', 'not_administrator'].includes(reasonCode(err))) return null;
        throw err;
      }
    },
    overview: () => ask('InstanceOverview'),
    /** Whether a node could keep files with these settings; without any, with its own or the ones it proposes. */
    nodeCheck: (nodeId, settings = null) => ask('NodeCheck', { settings }, { ...SLOW, targetNodeId: nodeId }),
    /** Turns the store on on a node with these settings, or changes them. */
    nodeSet: (nodeId, settings) => send('NodeSettingsSet', { settings }, { ...SLOW, targetNodeId: nodeId }),
    nodeSwitch: (nodeId, on) => send('HostSwitch', { on }, { ...SLOW, targetNodeId: nodeId }),
    /** What I, a person or a key may do in a bucket. */
    rights: (bucket, subjectType = 'me', subjectId = '') => ask('BucketRights', { bucket, subjectType, subjectId }),
    config: async (bucket) => (await ask('BucketConfigGet', { bucket })).config,
    access: async (bucket) => (await ask('BucketAccessGet', { bucket })).access,
    /** People and groups whose name or login has `text` in it, `{ subjects, more }`; the server takes at least two characters. */
    findSubjects: (text) => ask('SubjectFind', { text }),
    objects: (bucket, fields) => ask('ObjectList', { bucket, prefix: '', view: 'current', cursor: null, limit: PAGE, ...fields }),
    versions: (bucket, key, cursor = null) => ask('ObjectVersionList', { bucket, key, cursor, limit: 100 }),
    /** One version, or the current one; `sourceVersion` names it as the data catalogue does. */
    head: async (bucket, key, versionId = null, sourceVersion = null) => (await ask('ObjectHead', { bucket, key, versionId, sourceVersion })).object,
    /** The files that meet `query` in every bucket this person may read, the newest first; `after` is the `next` of the answer before. */
    find: (query, limit, after = null) => ask('ObjectSearch', { query, limit, after }, SLOW),
    /** How the description of a file changed, the newest first. */
    described: async (bucket, key) => (await ask('ObjectDescribed', { bucket, key })).changes,
    /** The files sent to a bucket and what came of them, the newest first, `{ transfers, checking, next }`. */
    sent: (bucket, fields) => ask('TransferList', { bucket, ...fields }, SLOW),
    /** The files of a bucket whose SHA-256 is not known, `{ files, bytes, running }`. */
    unsummed: (bucket) => ask('BucketSums', { bucket, run: null }),
    /** How the files of a bucket went whose time was over, and with `count` what it holds: `{ files, startsMs, progress }`. */
    keeping: (bucket, count = false) => ask('BucketKeepingGet', { bucket, count }, SLOW),
    /**
     * How much `{ kind: 'node' | 'bucket' | 'all', id }` held day by day, and what is to come: `{ days, room, outlook,
     * away }`. A disk is asked about on its own node.
     */
    held: ({ kind, id }) => ask('Occupancy', { disk: kind === 'node', bucket: kind === 'bucket' ? id : null }, { ...SLOW, ...(kind === 'node' ? { targetNodeId: id } : {}) }),
    /** What could go there when room is short, `{ spare, away }`, the largest first. */
    spare: ({ kind, id }) => ask('SpareList', { disk: kind === 'node', bucket: kind === 'bucket' ? id : null }, { ...SLOW, ...(kind === 'node' ? { targetNodeId: id } : {}) }),
    keys: async () => (await ask('KeyList')).keys,
    presign: async (bucket, key, fields) => ask('ObjectPresign', {
      bucket, key, operation: 'download', versionId: null, uploadId: null, partNumbers: [], contentType: null, downloadName: null, ttlSecs: 60, origin: null, ...fields,
    }),
    /** What a deletion for good would take now, and what would stay. */
    purgePlan: (fields) => ask('ObjectPurge', { ...fields, dryRun: true, confirm: '', plan: null }, SLOW),
    /** A change. */
    async slow(name, fields) {
      const answer = await send(name, fields, SLOW);
      memory.learn(name, fields, answer);
      return answer;
    },
    /**
     * Rights of many keys: the server takes a hundred at a time. `used` is when each was last used, as far as the
     * nodes that answered know.
     */
    async keyRights(ids) {
      const out = { keys: new Map(), used: new Map(), away: new Map(), incomplete: false };
      for (let i = 0; i < ids.length; i += 100) {
        const part = await ask('KeyRights', { accessKeyIds: ids.slice(i, i + 100) });
        for (const k of part.keys) {
          out.keys.set(k.accessKeyId, k.buckets);
          if (k.lastUsedAtMs != null) out.used.set(k.accessKeyId, Number(k.lastUsedAtMs));
        }
        for (const n of part.away) out.away.set(n.nodeId, n.name);
        out.incomplete ||= part.incomplete;
      }
      return { ...out, away: [...out.away.values()] };
    },
  };
}

/**
 * The names of people and groups, `{ users: [{ id, name, admin }], groups: [{ id,
 * name, members }] }`, for the answers that carry only their ids: keys, and
 * the access list of a bucket whose rules do not read. The directory answers
 * an administrator of the `platform`; for anybody else the lists are empty.
 */
export async function readDirectory(platform) {
  if (!platform) return { known: false, users: [], groups: [] };
  const ask = (kind) => ApiBinary.action(kind).catch(() => null);
  const [users, groups] = await Promise.all([ask('iamListUsersRequest'), ask('iamListGroupsRequest')]);
  return {
    // Without the right to read the list of people their names are not known; they are not gone.
    known: Boolean(users && groups),
    users: (users?.users || []).map((u) => ({ type: 'user', id: u.id, name: u.displayName?.trim() || u.username, admin: u.isAdmin === true || u.role === 'admin' })),
    groups: (groups?.groups || []).map((g) => ({ type: 'group', id: g.id, name: groupName(g), members: Number(g.memberCount) })),
  };
}

/** Projects the reader belongs to, `[{ id, name }]`; none when the server does not give them out. */
export async function readProjects() {
  const answer = await ApiBinary.one('projectStudioProjectsListRequest', { includeArchived: false }).catch(() => null);
  return (answer?.projects || []).map((p) => ({ id: p.projectId, name: p.name || p.projectId })).sort((a, b) => a.name.localeCompare(b.name));
}

