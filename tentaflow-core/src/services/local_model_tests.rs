// ===== File: services/local_model_tests.rs - which folders and files are a model, and how one arrives =====

use super::*;
use crate::services::manifest::registry;
use serde_json::json;

const CONFIG: &str = r#"{"model_type":"llama","architectures":["LlamaForCausalLM"],"num_hidden_layers":2,
    "hidden_size":64,"num_attention_heads":4,"num_key_value_heads":2,"intermediate_size":128,
    "vocab_size":1000,"max_position_embeddings":2048,"torch_dtype":"bfloat16"}"#;

fn write(path: &Path, bytes: impl AsRef<[u8]>) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, bytes).unwrap();
}

/// A folder as `save_pretrained` leaves it.
fn model_folder(folder: &Path) {
    write(&folder.join("config.json"), CONFIG);
    write(&folder.join("model.safetensors"), [0; 100]);
    write(&folder.join("tokenizer.json"), "{}");
}

fn problem(kind: DiskModel, path: &Path) -> Problem {
    let found = check(kind, path.to_str().unwrap());
    assert!(found.model.is_none() && found.choices.is_empty());
    found.refusal.unwrap().problem
}

fn model(kind: DiskModel, path: &Path) -> Model {
    let found = check(kind, path.to_str().unwrap());
    found.model.unwrap_or_else(|| panic!("{:?}", found.refusal))
}

#[test]
fn a_folder_is_told_what_it_lacks_until_it_is_a_model() {
    let dir = tempfile::tempdir().unwrap();
    let folder = dir.path().join("Bielik raporty");
    assert_eq!(
        check(DiskModel::Folder, "models/x")
            .refusal
            .unwrap()
            .problem,
        Problem::NotAbsolute
    );
    assert_eq!(problem(DiskModel::Folder, &folder), Problem::NotFound);
    write(&folder.join("weights.txt"), "x");
    assert_eq!(
        problem(DiskModel::Folder, &folder.join("weights.txt")),
        Problem::NotAFolder
    );
    assert_eq!(problem(DiskModel::Folder, &folder), Problem::NoConfig);
    write(&folder.join("config.json"), CONFIG);
    assert_eq!(problem(DiskModel::Folder, &folder), Problem::NoWeights);
    write(&folder.join("model-00001-of-00002.safetensors"), [0; 10]);
    let index = r#"{"weight_map":{"a":"model-00001-of-00002.safetensors","b":"model-00002-of-00002.safetensors"}}"#;
    write(&folder.join("model.safetensors.index.json"), index);
    let lacks = check(DiskModel::Folder, folder.to_str().unwrap())
        .refusal
        .unwrap();
    assert_eq!(
        (lacks.problem, lacks.detail.as_str()),
        (Problem::MissingFile, "model-00002-of-00002.safetensors")
    );
    write(&folder.join("model-00002-of-00002.safetensors"), [0; 5]);
    write(&folder.join(".DS_Store"), [0; 1000]);

    let found = model(DiskModel::Folder, &folder);
    assert_eq!(found.path, folder.to_str().unwrap());
    assert_eq!(found.name, "Bielik-raporty");
    assert_eq!(found.files, 5);
    assert_eq!(
        found.size_bytes,
        (1 + CONFIG.len() + 10 + 5 + index.len()) as u64
    );
}

#[test]
fn older_weights_are_for_the_engines_that_read_them() {
    let dir = tempfile::tempdir().unwrap();
    write(&dir.path().join("config.json"), CONFIG);
    write(&dir.path().join("pytorch_model.bin"), [0; 10]);
    model(DiskModel::Folder, dir.path());
    assert_eq!(
        problem(DiskModel::SafetensorsFolder, dir.path()),
        Problem::NoWeights
    );
}

/// `models--speakleasy--bielik` with its files as links into `blobs`, the way the hub's client keeps them.
#[cfg(unix)]
fn hub_cache(root: &Path) -> PathBuf {
    let repo = root.join("models--speakleasy--bielik");
    let snapshot = repo.join("snapshots/abc");
    write(&repo.join("refs/main"), "abc\n");
    std::fs::create_dir_all(&snapshot).unwrap();
    for (name, blob, text) in [
        ("config.json", "c1", CONFIG),
        ("model.safetensors", "w1", "weights"),
    ] {
        write(&repo.join("blobs").join(blob), text);
        std::os::unix::fs::symlink(format!("../../blobs/{blob}"), snapshot.join(name)).unwrap();
    }
    repo
}

#[cfg(unix)]
#[test]
fn a_repository_of_the_hub_cache_is_found_by_its_folder_and_keeps_its_name() {
    let dir = tempfile::tempdir().unwrap();
    let repo = hub_cache(dir.path());
    let found = model(DiskModel::Folder, &repo);
    assert_eq!(found.name, "speakleasy/bielik");
    assert_eq!(Path::new(&found.path), repo.join("snapshots/abc"));
}

#[test]
fn one_gguf_is_a_model_and_several_are_a_choice() {
    let dir = tempfile::tempdir().unwrap();
    let at = |name: &str| dir.path().join(name);
    write(&at("notes.gguf"), "not a model");
    assert_eq!(problem(DiskModel::Gguf, dir.path()), Problem::NoWeights);
    std::fs::remove_file(at("notes.gguf")).unwrap();

    write(&at("bielik-Q4_K_M.gguf"), b"GGUF1234");
    write(&at("mmproj-bielik.gguf"), b"GGUF");
    let only = model(DiskModel::Gguf, dir.path());
    assert_eq!(only.name, "bielik-Q4_K_M");
    assert_eq!((only.files, only.size_bytes), (1, 8));
    assert_eq!(model(DiskModel::Gguf, &at("bielik-Q4_K_M.gguf")), only);

    write(&at("bielik-Q8_0-00001-of-00002.gguf"), b"GGUF1");
    let several = check(DiskModel::Gguf, dir.path().to_str().unwrap());
    assert!(several.model.is_none() && several.refusal.is_none());
    let names: Vec<_> = several
        .choices
        .iter()
        .map(|c| Path::new(&c.path).file_name().unwrap().to_str().unwrap())
        .collect();
    assert_eq!(
        names,
        ["bielik-Q4_K_M.gguf", "bielik-Q8_0-00001-of-00002.gguf"]
    );

    // Whichever part a person points at, the engine opens the first, and it needs them all.
    write(&at("other-00002-of-00002.gguf"), b"GGUF22");
    for (part, missing) in [
        ("other-00002-of-00002.gguf", "other-00001-of-00002.gguf"),
        (
            "bielik-Q8_0-00001-of-00002.gguf",
            "bielik-Q8_0-00002-of-00002.gguf",
        ),
    ] {
        let refused = check(DiskModel::Gguf, at(part).to_str().unwrap())
            .refusal
            .unwrap();
        assert_eq!(
            (refused.problem, refused.detail.as_str()),
            (Problem::MissingFile, missing)
        );
    }
    write(&at("bielik-Q8_0-00002-of-00002.gguf"), b"GGUF22");
    let split = model(DiskModel::Gguf, &at("bielik-Q8_0-00002-of-00002.gguf"));
    assert_eq!(
        Path::new(&split.path),
        at("bielik-Q8_0-00001-of-00002.gguf")
    );
    assert_eq!(
        (split.name.as_str(), split.files, split.size_bytes),
        ("bielik-Q8_0", 2, 11)
    );
}

#[test]
fn a_whisper_file_is_told_by_its_first_bytes() {
    let dir = tempfile::tempdir().unwrap();
    write(&dir.path().join("pytorch_model.bin"), "PK..");
    assert_eq!(problem(DiskModel::Ggml, dir.path()), Problem::NoWeights);
    write(&dir.path().join("ggml-medium.bin"), b"lmgg....");
    assert_eq!(
        model(DiskModel::Ggml, &dir.path().join("ggml-medium.bin")).name,
        "ggml-medium"
    );
}

#[test]
fn a_deploy_keeps_the_place_so_that_the_models_root_can_move() {
    let root = tempfile::tempdir().unwrap();
    let elsewhere = tempfile::tempdir().unwrap();
    let vllm = registry().by_id("vllm").unwrap();
    model_folder(&root.path().join("uploaded/bielik"));
    model_folder(elsewhere.path());
    let settled = |place: &Path, name: &str| {
        let mut config = json!({"local_model": place, "model_repo": name});
        settle_in(vllm, &mut config, root.path()).map(|path| (path.unwrap(), config))
    };

    let inside = root.path().join("uploaded/bielik");
    let (path, mut config) = settled(&inside, "bielik").unwrap();
    assert_eq!(
        (path, &config["local_model"]),
        (inside.clone(), &json!("uploaded/bielik"))
    );
    // The service starts again from what it kept.
    assert_eq!(
        settle_in(vllm, &mut config, root.path()),
        Ok(Some(inside.clone()))
    );
    let (path, config) = settled(elsewhere.path(), "org/final").unwrap();
    assert_eq!(
        (path.as_path(), &config["local_model"]),
        (elsewhere.path(), &json!(elsewhere.path()))
    );

    assert!(settled(&inside, " ").unwrap_err().contains("needs a name"));
    assert_eq!(settled(&inside, "bielik --port 1").unwrap_err(), NAME_RULE);
    assert!(settled(&root.path().join("gone"), "bielik")
        .unwrap_err()
        .starts_with("there is no model vLLM can load at "));

    let mut from_the_hub = json!({"model_repo": "org/name", "local_model": ""});
    assert_eq!(settle_in(vllm, &mut from_the_hub, root.path()), Ok(None));
    assert_eq!(
        from_the_hub,
        json!({"model_repo": "org/name", "local_model": ""})
    );
    let ollama = registry().by_id("ollama").unwrap();
    let refused = settle_in(
        ollama,
        &mut json!({"local_model": inside, "model_repo": "x"}),
        root.path(),
    );
    assert!(refused
        .unwrap_err()
        .ends_with("does not load a model from a folder"));
}

#[cfg(unix)]
#[test]
fn a_container_sees_the_model_and_all_it_links_to() {
    let root = tempfile::tempdir().unwrap();
    let elsewhere = tempfile::tempdir().unwrap();
    let real = |path: &Path| path.canonicalize().unwrap();
    model_folder(&root.path().join("uploaded/bielik"));
    let models = crate::paths::CONTAINER_MODELS_PATH;
    let seen = in_container_of(&root.path().join("uploaded/bielik"), root.path()).unwrap();
    assert_eq!(seen, (format!("{models}/uploaded/bielik"), None));

    let folder = elsewhere.path().join("final");
    model_folder(&folder);
    let seen = in_container_of(&folder, root.path()).unwrap();
    assert_eq!(seen, (CONTAINER_PATH.to_string(), Some(real(&folder))));
    let gguf = elsewhere.path().join("gguf/bielik.gguf");
    write(&gguf, b"GGUF");
    let seen = in_container_of(&gguf, root.path()).unwrap();
    assert_eq!(
        seen,
        (
            format!("{CONTAINER_PATH}/bielik.gguf"),
            Some(real(gguf.parent().unwrap()))
        )
    );

    // The files of the hub's cache lie in `blobs`, so the whole repository is mounted.
    let repo = hub_cache(elsewhere.path());
    let seen = in_container_of(&repo.join("snapshots/abc"), root.path()).unwrap();
    assert_eq!(
        seen,
        (format!("{CONTAINER_PATH}/snapshots/abc"), Some(real(&repo)))
    );

    std::os::unix::fs::symlink(folder.join("tokenizer.json"), folder.join("linked.json")).unwrap();
    assert!(in_container_of(&folder, root.path())
        .unwrap_err()
        .contains("cannot follow"));
}

#[test]
fn the_memory_calculator_reads_the_folder() {
    let dir = tempfile::tempdir().unwrap();
    model_folder(dir.path());
    write(
        &dir.path().join("tokenizer_config.json"),
        r#"{"chat_template":"{{ messages }}"}"#,
    );
    let (spec, weights) = spec(dir.path(), "bielik", None).unwrap();
    assert_eq!(
        (spec.num_hidden_layers, spec.hidden_size, weights),
        (2, 64, 100)
    );
    assert_eq!(chat_template(dir.path()).as_deref(), Some("{{ messages }}"));
}

fn file(path: &str, size_bytes: u64) -> File {
    File {
        path: path.into(),
        size_bytes,
    }
}

fn opened(dir: &Path, name: &str, files: &[File]) -> String {
    start_in(dir, "ewa", DiskModel::Folder, name, files)
        .unwrap()
        .unwrap()
}

#[test]
fn an_upload_becomes_a_model_once_every_byte_is_there() {
    let dir = tempfile::tempdir().unwrap();
    let files = [
        file("config.json", CONFIG.len() as u64),
        file("model.safetensors", 10),
        file("extra/empty.txt", 0),
    ];
    let id = opened(dir.path(), "bielik", &files);
    let add = |file: u32, offset: u64, bytes: &[u8]| add("ewa", &id, file, offset, bytes);
    assert_eq!(add(0, 0, CONFIG.as_bytes()), Ok(Ok(CONFIG.len() as u64)));
    assert_eq!(add(1, 0, b"01234"), Ok(Ok(5)));
    // Its answer was lost and the piece comes again, then one that skips some bytes: both hear where the copy ends.
    assert_eq!(add(1, 0, b"01234"), Ok(Ok(5)));
    assert_eq!(add(1, 7, b"789"), Ok(Ok(5)));
    assert!(finish("ewa", &id).unwrap_err().contains("not complete"));
    assert!(add(1, 5, b"567890").unwrap_err().contains("more bytes"));
    assert!(!dir.path().join("bielik").exists());
    assert_eq!(add(1, 5, b"56789"), Ok(Ok(10)));

    let gone = |owner: &str| finish(owner, &id).unwrap().refusal.map(|r| r.problem);
    assert_eq!(gone("adam"), Some(Problem::UploadGone));
    let done = finish("ewa", &id).unwrap().model.unwrap();
    assert_eq!(
        (done.name.as_str(), Path::new(&done.path)),
        ("bielik", dir.path().join("bielik").as_path())
    );
    assert_eq!(
        std::fs::read(dir.path().join("bielik/model.safetensors")).unwrap(),
        b"0123456789"
    );
    assert!(dir.path().join("bielik/extra/empty.txt").exists());
    assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 1);
    assert_eq!(gone("ewa"), Some(Problem::UploadGone));

    let again = start_in(dir.path(), "ewa", DiskModel::Folder, "bielik", &files)
        .unwrap()
        .unwrap_err();
    assert_eq!(
        (again.problem, Path::new(&again.detail)),
        (Problem::NameTaken, dir.path().join("bielik").as_path())
    );
}

#[test]
fn what_is_no_model_is_refused_before_it_is_sent_and_after() {
    let dir = tempfile::tempdir().unwrap();
    let start = |kind, name: &str, files: &[File]| start_in(dir.path(), "ewa", kind, name, files);
    let whole = [file("config.json", 2), file("model.safetensors", 1)];
    for name in ["", "../x", "a/b", ".hidden", "a b", "ż"] {
        assert_eq!(
            start(DiskModel::Folder, name, &whole),
            Err(NAME_RULE.into()),
            "{name}"
        );
    }
    for path in [
        "../config.json",
        "/etc/config.json",
        "a//b",
        "a/./b",
        "a\\b",
        "",
    ] {
        let files = [
            file(path, 1),
            file("config.json", 2),
            file("model.safetensors", 1),
        ];
        assert!(
            start(DiskModel::Folder, "x", &files)
                .unwrap_err()
                .contains("outside"),
            "{path}"
        );
    }
    let refused = |kind, files: &[File]| start(kind, "x", files).unwrap().unwrap_err().problem;
    assert_eq!(refused(DiskModel::Folder, &whole[1..]), Problem::NoConfig);
    assert_eq!(refused(DiskModel::Folder, &whole[..1]), Problem::NoWeights);
    assert_eq!(refused(DiskModel::Gguf, &whole), Problem::NoWeights);
    assert_eq!(
        refused(DiskModel::Gguf, &[file("a.gguf", 1), file("b.gguf", 1)]),
        Problem::SeveralModels
    );
    assert_eq!(
        refused(DiskModel::Gguf, &[file("a-00001-of-00002.gguf", 1)]),
        Problem::MissingFile
    );
    assert_eq!(
        refused(
            DiskModel::Folder,
            &[
                file("config.json", 2),
                file("model.safetensors", u64::MAX / 2)
            ]
        ),
        Problem::NoSpace
    );

    // Named like a model, and not one: nothing of it stays.
    let id = start(DiskModel::Gguf, "x", &[file("a.gguf", 4)])
        .unwrap()
        .unwrap();
    assert_eq!(
        start(DiskModel::Folder, "x", &whole)
            .unwrap()
            .unwrap_err()
            .problem,
        Problem::NameTaken
    );
    assert_eq!(add("ewa", &id, 0, 0, b"text"), Ok(Ok(4)));
    assert_eq!(
        finish("ewa", &id).unwrap().refusal.unwrap().problem,
        Problem::NoWeights
    );
    let id = start(DiskModel::Folder, "x", &whole).unwrap().unwrap();
    assert_eq!(add("ewa", &id, 0, 0, b"{}"), Ok(Ok(2)));
    cancel("adam", &id);
    assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 1);
    cancel("ewa", &id);
    assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 0);
}
