// ============ File: tests/role_catalog_repo_test.rs ============
//
// Pelne pokrycie warstwy `services::role_catalog::repo` plus emiterow audit.
// Testy korzystaja z realnej bazy SQLite (tempfile) i pelnego stosu migracji,
// dzieki czemu seed v40/v41 jest aktywny i mozemy weryfikowac:
//   * read API na seedowanych 14 rolach,
//   * walidacje (slug, translacje, ikona, color_hint),
//   * patch logic + multi-tenant isolation,
//   * audit log + hash chain integrity.

use std::collections::BTreeMap;

use tempfile::TempDir;

use tentaflow_core::db::DbPool;
use tentaflow_core::services::role_catalog::{
    create_role, get_role, list_active_locale_codes, list_roles, RoleCatalogError, RoleCreateInput,
    RoleKind, RoleListFilter, VisibilityScope,
};

const ORG_DEFAULT: &str = "org-default";
const ACTOR: &str = "u-admin";

fn open() -> (TempDir, DbPool) {
    let dir = TempDir::new().expect("tempdir");
    let path = dir.path().join("role_catalog_repo.db");
    let pool = tentaflow_core::db::init(&path).expect("init db");
    (dir, pool)
}

fn pl_en(name_pl: &str, name_en: &str) -> BTreeMap<String, String> {
    let mut m = BTreeMap::new();
    m.insert("pl".to_string(), name_pl.to_string());
    m.insert("en".to_string(), name_en.to_string());
    m
}

fn minimal_input(slug: &str) -> RoleCreateInput {
    RoleCreateInput {
        org_id: ORG_DEFAULT.to_string(),
        slug: slug.to_string(),
        kind: RoleKind::Other,
        name_translations: pl_en("Rola", "Role"),
        description_translations: BTreeMap::new(),
        icon: None,
        color_hint: None,
        is_manager: false,
        default_visibility_scope: VisibilityScope::Assigned,
    }
}

// -----------------------------------------------------------------------------
// 21. test_multi_tenant_isolation
// -----------------------------------------------------------------------------
#[test]
fn test_multi_tenant_isolation() {
    let (_d, pool) = open();
    // Tworzymy druga organizacje + jej locale rownolegle, omijajac warstwe
    // services::org (ktora wymagalaby szerszego scope'u). Multi-tenant
    // isolation tutaj weryfikujemy po stronie role_catalog.
    {
        let conn = pool.write().unwrap();
        conn.execute(
            "INSERT INTO organizations (org_id, name, slug, status, created_at) \
             VALUES ('org-foo', 'Foo', 'foo', 'active', '2026-01-01T00:00:00Z')",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO platform_locales (id, org_id, code, display_name, is_default, is_active) \
             VALUES ('loc-foo-pl', 'org-foo', 'pl', 'Polski', 1, 1)",
            [],
        )
        .unwrap();
    }

    let locales = list_active_locale_codes(&pool, "org-foo").unwrap();
    assert_eq!(locales, vec!["pl".to_string()]);

    // W org-foo locale to tylko `pl` - wystarczy jeden klucz w translacjach.
    let mut foo_input = RoleCreateInput {
        org_id: "org-foo".to_string(),
        slug: "foo_only_role".to_string(),
        kind: RoleKind::Other,
        name_translations: {
            let mut m = BTreeMap::new();
            m.insert("pl".to_string(), "Rola org-foo".to_string());
            m
        },
        description_translations: BTreeMap::new(),
        icon: None,
        color_hint: None,
        is_manager: false,
        default_visibility_scope: VisibilityScope::Assigned,
    };
    let foo_role = create_role(&pool, ACTOR, foo_input.clone()).unwrap();
    assert_eq!(foo_role.org_id, "org-foo");

    // org-default NIE powinno widziec roli z org-foo.
    let default_roles = list_roles(&pool, ORG_DEFAULT, RoleListFilter::default()).unwrap();
    assert!(default_roles.iter().all(|r| r.slug != "foo_only_role"));
    // get_role po org-default + foo_role.id zwraca NotFound.
    let err = get_role(&pool, ORG_DEFAULT, &foo_role.id).unwrap_err();
    assert!(matches!(err, RoleCatalogError::NotFound(_)));

    // Slug "foo_only_role" jest unikalny w obrebie org-foo, ale wolny dla
    // org-default - sprawdzmy ze unikalnosc jest scoped do org.
    foo_input.org_id = ORG_DEFAULT.to_string();
    foo_input.name_translations = pl_en("Rola default", "Default Role");
    let default_role = create_role(&pool, ACTOR, foo_input).unwrap();
    assert_eq!(default_role.org_id, ORG_DEFAULT);
    assert_eq!(default_role.slug, "foo_only_role");
}

// -----------------------------------------------------------------------------
// 23. test_audit_log_chain_integrity
// -----------------------------------------------------------------------------
#[test]
fn test_audit_log_chain_integrity() {
    let (_d, pool) = open();
    let _r1 = create_role(&pool, ACTOR, minimal_input("chain_1")).unwrap();
    let _r2 = create_role(&pool, ACTOR, minimal_input("chain_2")).unwrap();
    let _r3 = create_role(&pool, ACTOR, minimal_input("chain_3")).unwrap();

    let conn = pool.read().unwrap();
    let mut stmt = conn
        .prepare(
            "SELECT id, prev_hash, hash FROM audit_log \
             WHERE action = 'role_catalog.created' ORDER BY id ASC",
        )
        .unwrap();
    let rows: Vec<(i64, Vec<u8>, Vec<u8>)> = stmt
        .query_map([], |r| {
            Ok((
                r.get::<_, i64>(0)?,
                r.get::<_, Vec<u8>>(1)?,
                r.get::<_, Vec<u8>>(2)?,
            ))
        })
        .unwrap()
        .map(|r| r.unwrap())
        .collect();
    assert!(
        rows.len() >= 3,
        "expected at least 3 audit rows for 3 creates"
    );
    // Lancuch: prev_hash row[i] == hash row[i-1] dla i >= 1. Sprawdz ostatnie 3.
    let tail = &rows[rows.len() - 3..];
    for i in 1..tail.len() {
        let prev_hash_of_current = &tail[i].1;
        let hash_of_previous = &tail[i - 1].2;
        assert_eq!(
            prev_hash_of_current,
            hash_of_previous,
            "audit hash chain broken between row {} and {}",
            tail[i - 1].0,
            tail[i].0
        );
        assert_eq!(prev_hash_of_current.len(), 32);
        assert_eq!(hash_of_previous.len(), 32);
    }
}
