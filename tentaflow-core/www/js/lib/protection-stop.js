// ===== File: lib/protection-stop.js - why data protection stopped an operation, in the reader's words =====

import { I18n } from '/js/i18n.js';

// Codes of the data protection layer, grouped by what the reader can do about them.
// A code outside this list still says that data protection stopped the operation.
const GROUPS = {
  unreadable_text: 'text', unsupported_encoding: 'text', lossy_text: 'text', empty_document: 'text', pdf_unreadable: 'text',
  office_unreadable: 'text', office_xml: 'text', image_unreadable: 'text', invalid_blob: 'text', binary_record: 'text',
  unsupported_format: 'format', binary_input: 'format', unapproved_binary: 'format', unsupported_payload: 'format',
  unsupported_training_format: 'format',
  file_size_limit: 'size', text_size_limit: 'size', office_size_limit: 'size', marker_limit: 'size', too_many_inputs: 'size',
  training_size: 'size',
  classifier_unavailable: 'check', detector_unavailable: 'check', evidence_unavailable: 'check', answer_unavailable: 'check',
  speech_model_unavailable: 'check', speech_rules_unavailable: 'check', inspection_unavailable: 'check',
  schema_mismatch: 'review', missing_private_field: 'review', residual_data: 'review', expected_object: 'review',
  missing_records: 'review', unsafe_field: 'review', numeric_identifier: 'review', secret: 'review', marker_conflict: 'review',
  unexpected_marker: 'review', unhandled_refusal: 'review',
  personal_data_in_public_field: 'public_field', personal_data_in_address: 'address',
  malformed_marker: 'marker',
  invalid_or_expired_marker: 'recipient', release_target_mismatch: 'destination', release_not_approved: 'not_approved',
  unbound_service: 'model', ambiguous_model: 'model', model_changed: 'model', model_version_conflict: 'model',
  unverified_peer: 'model', local_only: 'model', uncontrolled_provider: 'model',
  model_version_required: 'version', service_outdated: 'service',
  version_mismatch: 'changed', evidence_conflict: 'changed', index_version_conflict: 'changed', index_version_unknown: 'changed',
  access_denied: 'access', tenant_mismatch: 'access',
  training_review_expired: 'copy_expired', use_training_copy: 'use_copy', approved_training_copy_required: 'copy_required',
  training_copy_unchecked: 'copy_unchecked', training_copy_undecided: 'copy_undecided',
  training_copy_detected: 'copy_detected', training_copy_confirmed: 'copy_confirmed',
  voice_has_no_copy: 'voice',
};

const CODE = /(?:data protection blocked the operation|privacy review required) \(([a-z_]+)\)|\bdata_protection\.([a-z_]+)/;

/// The sentence for a recorded error; '' when something else than data protection caused it.
export function protectionStop(text) {
  const found = CODE.exec(text);
  if (!found) return '';
  const code = found[1] ?? found[2];
  return I18n.t(`protection_stop.${Object.hasOwn(GROUPS, code) ? GROUPS[code] : 'other'}`);
}

// An identifier or digest names nothing to a reader.
const OPAQUE = /\b[0-9a-f]{8}(?:-[0-9a-f]{4}){3}-[0-9a-f]{12}\b|\b(?=[0-9a-f]*\d)(?=\d*[a-f])[0-9a-f]{12,}\b/gi;

export const withoutIds = (text) => text.replace(OPAQUE, '…');
