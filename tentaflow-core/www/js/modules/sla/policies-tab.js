// ===== File: modules/sla/policies-tab.js - SLA policies of Flow Builder: the cells of their list and what its buttons do =====
//
// Without `sla.manage` (`PolicyListResponse.canManage` false) the list is read-only. A policy that governs flows cannot be
// deleted, and the reason says how many.

import { ApiBinary } from '/js/protocol/api-binary-shim.js';
import { escapeHtml, toast } from '/js/utils.js';
import { TfWindow } from '/js/components/tf-window.js';
import { T, callsText, failureText, thresholdsText, threadsText, unlessRefused } from './model.js';
import { openPolicyEditor } from './policy-editor.js';

const cell = ({ main, sub }) => `<div>${escapeHtml(main)}</div>${sub ? `<div class="tf-table__cell-sub">${escapeHtml(sub)}</div>` : ''}`;

/** The cells of one policy (plain data, so an unchanged list can be recognised). */
export function policyRow(policy, { bus = false } = {}) {
  const { spec } = policy;
  const count = policy.assignedFlows ?? 0;
  return {
    id: policy.id, name: spec.name, assignedFlows: count,
    threads: cell(threadsText(spec, { bus })), calls: cell(callsText(spec, { bus })), thresholds: cell(thresholdsText(spec)),
    services: count > 0 ? escapeHtml(T('services_count', { count, n: count })) : `<span class="tf-table__muted">${escapeHtml(T('services_none'))}</span>`,
  };
}

/** The ids of the policies that govern at least one flow fed from TentaBus (its list row carries a `busConsumer`). */
export const busPolicyIdsOf = (flows) => new Set(flows.filter((flow) => flow.busConsumer && flow.slaPolicyId && !flow.isSystem).map((flow) => flow.slaPolicyId));

/** Reads the policies. The list answers for the caller's own organization. */
export const loadPolicies = () => ApiBinary.one('slaPolicyListRequest', {});

/** Index of a `PolicyListResponse` by policy id. */
export const policiesById = (policies) => new Map(policies.map((policy) => [policy.id, policy]));

/**
 * The tab's actions: new, edit and delete, each followed by `onChanged()` so the
 * screen reloads the list. `policies()` answers the current list.
 */
export function policyActions({ policies, onChanged }) {
  const find = (id) => policies().find((policy) => policy.id === id);
  return {
    onNew: () => openPolicyEditor({ onSaved: onChanged }),
    onEdit: (id) => {
      const policy = find(id);
      if (policy) openPolicyEditor({ policy, onSaved: onChanged });
    },
    onDelete: async (id) => {
      const policy = find(id);
      if (!policy) return;
      const ok = await TfWindow.confirm({ cls: 'os-window',
        title: T('delete_confirm_title'),
        message: T('delete_confirm_msg', { name: policy.spec.name }),
        description: T('delete_confirm_desc'),
        confirmLabel: T('delete_confirm_btn'),
        cancelLabel: T('delete_cancel_btn'),
        danger: true,
      });
      if (!ok) return;
      try {
        unlessRefused(await ApiBinary.action('slaPolicyDeleteRequest', { policyId: id }));
        toast(T('deleted_ok', { name: policy.spec.name }), 'success');
        onChanged();
      } catch (err) {
        toast(failureText(err), 'error');
        onChanged();
      }
    },
  };
}
