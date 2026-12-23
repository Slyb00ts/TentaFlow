// =============================================================================
// File: s3/templates.rs - space templates (ML 31, plan §6.7, S3-5).
//
//       A "space" is a bucket set up for one kind of data or source: DICOM,
//       descriptions of examinations, omics, histopathology, HIS/FHIR, the
//       bronze/silver/gold zones of the lakehouse, project spaces and exports.
//       A template fixes versioning, the lifecycle (incomplete uploads,
//       noncurrent versions, expiry), the bucket tags and a suggested quota;
//       the request adds the name, the project, the quota and a group that
//       gets read and write. Encryption comes with SSE in S3-6.
// =============================================================================

use tentaflow_protocol::s3::S3SpaceTemplate;
use tentaflow_s3::store::lifecycle::{
    Expiration, LifecycleConfig, LifecycleRule, NoncurrentExpiration,
};

/// The bucket tag that holds the id of the template.
const SPACE_TAG: &str = "tentaflow:space";

const GIB: u64 = 1 << 30;
const TIB: u64 = 1 << 40;

fn t(
    id: &str,
    versioning: bool,
    quota_bytes: Option<u64>,
    noncurrent_days: Option<u32>,
    expire_days: Option<u32>,
) -> S3SpaceTemplate {
    S3SpaceTemplate {
        id: id.to_string(),
        versioning,
        quota_bytes,
        noncurrent_days,
        expire_days,
        abort_uploads_days: 7,
        tags: vec![
            (SPACE_TAG.to_string(), id.to_string()),
            (
                "tentaflow:zone".to_string(),
                match id {
                    "bronze" | "silver" | "gold" => id,
                    "export" => "export",
                    "projects" => "project",
                    "other" => "other",
                    _ => "source",
                }
                .to_string(),
            ),
        ],
    }
}

/// The templates, in the order the console shows them.
pub fn all() -> Vec<S3SpaceTemplate> {
    vec![
        // Sources: kept whole, previous versions for a month after a change.
        t("dicom", true, Some(50 * TIB), Some(30), None),
        t("descriptions", true, Some(TIB), Some(30), None),
        t("omics", true, Some(20 * TIB), Some(30), None),
        t("histopathology", true, Some(50 * TIB), Some(30), None),
        t("his-fhir", true, Some(TIB), Some(30), None),
        // Lakehouse zones: Iceberg writes new files, old versions are noise.
        t("bronze", true, Some(20 * TIB), Some(7), None),
        t("silver", true, Some(10 * TIB), Some(7), None),
        t("gold", true, Some(5 * TIB), Some(14), None),
        t("projects", true, Some(500 * GIB), Some(30), None),
        // Exports leave the system; what stays expires after 30 days.
        t("export", false, Some(TIB), None, Some(30)),
        // Any other files: no limit, and a month to take a mistake back.
        t("other", true, None, Some(30), None),
    ]
}

pub fn get(id: &str) -> Option<S3SpaceTemplate> {
    all().into_iter().find(|t| t.id == id)
}

/// The template a bucket with these tags was made from.
pub fn of_tags(tags: &[(String, String)]) -> Option<String> {
    let (_, id) = tags.iter().find(|(name, _)| name == SPACE_TAG)?;
    get(id).map(|t| t.id)
}

/// The lifecycle a template gives its bucket.
pub fn lifecycle(t: &S3SpaceTemplate) -> LifecycleConfig {
    let mut rules = vec![LifecycleRule {
        id: "space-abort-incomplete-uploads".into(),
        enabled: true,
        prefix: None,
        filter: Some(Default::default()),
        expiration: None,
        noncurrent: None,
        abort_mpu_days: Some(t.abort_uploads_days),
    }];
    if let Some(days) = t.noncurrent_days {
        rules.push(LifecycleRule {
            id: "space-noncurrent-versions".into(),
            enabled: true,
            prefix: None,
            filter: Some(Default::default()),
            expiration: None,
            noncurrent: Some(NoncurrentExpiration {
                days,
                newer_versions: None,
            }),
            abort_mpu_days: None,
        });
    }
    if let Some(days) = t.expire_days {
        rules.push(LifecycleRule {
            id: "space-expire".into(),
            enabled: true,
            prefix: None,
            filter: Some(Default::default()),
            expiration: Some(Expiration {
                days: Some(days),
                date_ms: None,
                expired_object_delete_marker: None,
            }),
            noncurrent: None,
            abort_mpu_days: None,
        });
    }
    LifecycleConfig { rules }
}

#[cfg(test)]
mod tests {
    /// A template whose lifecycle the engine refuses would fail every
    /// `S3SpaceCreate` of it.
    #[test]
    fn every_template_gives_a_valid_lifecycle() {
        let all = super::all();
        let mut ids: Vec<&str> = all.iter().map(|t| t.id.as_str()).collect();
        ids.sort_unstable();
        ids.dedup();
        assert_eq!(ids.len(), all.len(), "duplicate template id");
        for t in &all {
            super::lifecycle(t)
                .validate()
                .unwrap_or_else(|e| panic!("template {}: {e}", t.id));
        }
    }
}
