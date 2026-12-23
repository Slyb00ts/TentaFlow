// ===== File: processes/camunda_import_tests.rs - tolerant Camunda 7 import: one fixture per mapping row, hostile input and round trips =====

use tentaflow_protocol::processes::{ProcessDiagnostic, ProcessDiagnosticSeverity as Severity, ProcessModel, ProcessNode, ProcessNodeKind, ProcessRetryBackoff, ProcessRetryPolicy, ServiceImplementation};

use super::bpmn::{export_xml, import_camunda_xml, import_camunda_xml_resolving, import_xml, CamundaImport};
use super::model::{all_nodes, validate_draft, validate_model};

const HEAD: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<bpmn:definitions xmlns:bpmn="http://www.omg.org/spec/BPMN/20100524/MODEL" xmlns:bpmndi="http://www.omg.org/spec/BPMN/20100524/DI" xmlns:dc="http://www.omg.org/spec/DD/20100524/DC" xmlns:di="http://www.omg.org/spec/DD/20100524/DI" xmlns:camunda="http://camunda.org/schema/1.0/bpmn" xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance" id="Definitions_1" targetNamespace="http://bpmn.io/schema/bpmn" exporter="Camunda Modeler" exporterVersion="5.0.0">"#;

fn process(body: &str) -> String {
    format!(
        "{HEAD}<bpmn:process id=\"Process_1\" name=\"Order\" isExecutable=\"true\" \
         camunda:historyTimeToLive=\"180\">{body}</bpmn:process></bpmn:definitions>"
    )
}

/// start -> `Task_1` -> end, written the way Camunda Modeler writes it.
fn linear(task: &str) -> String {
    process(&format!(
        r#"<bpmn:startEvent id="Start_1"><bpmn:outgoing>Flow_1</bpmn:outgoing></bpmn:startEvent>
        {task}
        <bpmn:endEvent id="End_1"><bpmn:incoming>Flow_2</bpmn:incoming></bpmn:endEvent>
        <bpmn:sequenceFlow id="Flow_1" sourceRef="Start_1" targetRef="Task_1"/>
        <bpmn:sequenceFlow id="Flow_2" sourceRef="Task_1" targetRef="End_1"/>"#
    ))
}

/// start -> split -> (`Task_A` | `Task_B`) -> join -> end with the given
/// condition elements on the two split flows.
fn gateway(condition_a: &str, condition_b: &str) -> String {
    process(&format!(
        r#"<bpmn:startEvent id="Start_1"/>
        <bpmn:exclusiveGateway id="Split_1"/>
        <bpmn:userTask id="Task_A"/>
        <bpmn:userTask id="Task_B"/>
        <bpmn:exclusiveGateway id="Join_1"/>
        <bpmn:endEvent id="End_1"/>
        <bpmn:sequenceFlow id="Flow_0" sourceRef="Start_1" targetRef="Split_1"/>
        <bpmn:sequenceFlow id="Flow_A" name="yes" sourceRef="Split_1" targetRef="Task_A">{condition_a}</bpmn:sequenceFlow>
        <bpmn:sequenceFlow id="Flow_B" sourceRef="Split_1" targetRef="Task_B">{condition_b}</bpmn:sequenceFlow>
        <bpmn:sequenceFlow id="Flow_A2" sourceRef="Task_A" targetRef="Join_1"/>
        <bpmn:sequenceFlow id="Flow_B2" sourceRef="Task_B" targetRef="Join_1"/>
        <bpmn:sequenceFlow id="Flow_E" sourceRef="Join_1" targetRef="End_1"/>"#
    ))
}

fn formal(language: &str, text: &str) -> String {
    let language = if language.is_empty() {
        String::new()
    } else {
        format!(" language=\"{language}\"")
    };
    format!(
        "<bpmn:conditionExpression xsi:type=\"bpmn:tFormalExpression\"{language}>{text}</bpmn:conditionExpression>"
    )
}

fn node<'a>(model: &'a ProcessModel, id: &str) -> &'a ProcessNode {
    all_nodes(model)
        .into_iter()
        .find(|node| node.id == id)
        .unwrap_or_else(|| panic!("node {id} missing"))
}

fn diagnostics<'a>(imported: &'a CamundaImport, code: &str) -> Vec<&'a ProcessDiagnostic> {
    imported
        .diagnostics
        .iter()
        .filter(|d| d.code == code)
        .collect()
}

fn only<'a>(imported: &'a CamundaImport, code: &str) -> &'a ProcessDiagnostic {
    let found = diagnostics(imported, code);
    assert_eq!(found.len(), 1, "{code} in {:#?}", imported.diagnostics);
    found[0]
}

fn assert_clean_import(imported: &CamundaImport) -> &ProcessModel {
    assert!(
        imported.diagnostics.iter().all(|d| !d.fatal),
        "unexpected fatal: {:#?}",
        imported.diagnostics
    );
    imported.model.as_ref().expect("model imported")
}

fn retry_of(model: &ProcessModel, id: &str) -> Option<ProcessRetryPolicy> {
    match &node(model, id).kind {
        ProcessNodeKind::ServiceTask { retry, .. } => retry.clone(),
        other => panic!("{id} is not a service task: {other:?}"),
    }
}

fn service_implementation(model: &ProcessModel, id: &str) -> ServiceImplementation {
    match &node(model, id).kind {
        ProcessNodeKind::ServiceTask { implementation, .. } => implementation.clone(),
        other => panic!("{id} is not a service task: {other:?}"),
    }
}

// ----- severity representation -----

#[test]
fn every_camunda_diagnostic_carries_a_severity_that_agrees_with_fatal() {
    let imported = import_camunda_xml(&linear(
        r#"<bpmn:scriptTask id="Task_1" scriptFormat="javascript" camunda:asyncBefore="true"><bpmn:script>x = 1</bpmn:script></bpmn:scriptTask>"#,
    ));
    assert!(!imported.diagnostics.is_empty());
    for diagnostic in &imported.diagnostics {
        let severity = diagnostic
            .severity
            .expect("tolerant diagnostics are graded");
        assert_eq!(
            diagnostic.fatal,
            severity == Severity::Fatal,
            "{diagnostic:?}"
        );
        assert!(
            diagnostic.code.starts_with("CAMUNDA_"),
            "{}",
            diagnostic.code
        );
    }
}

// ----- namespace detection and dispatch -----

// ----- mapping table: user tasks -----

// ----- mapping table: input/output parameters -----

// ----- mapping table: service tasks -----

// ----- unbound semantics -----

fn unbound_model() -> ProcessModel {
    let imported = import_camunda_xml(&linear(
        r#"<bpmn:serviceTask id="Task_1" camunda:delegateExpression="${bean}"/>"#,
    ));
    assert_clean_import(&imported).clone()
}

#[test]
fn a_draft_with_an_unbound_step_saves_but_never_publishes() {
    let model = unbound_model();
    validate_draft(&model).expect("a draft may carry an unbound step");
    let error = validate_model(&model).unwrap_err().to_string();
    assert!(error.contains("UNBOUND_IMPLEMENTATION"), "{error}");
    assert!(error.contains("Task_1"), "{error}");
}

// ----- mapping table: script tasks -----

#[test]
fn foreign_script_languages_are_fatal_for_the_element() {
    for format in ["javascript", "groovy", "python", "ruby", ""] {
        let attribute = if format.is_empty() {
            String::new()
        } else {
            format!(r#"scriptFormat="{format}""#)
        };
        let imported = import_camunda_xml(&linear(&format!(
            r#"<bpmn:scriptTask id="Task_1" {attribute}><bpmn:script>execution.setVariable("a", 1)</bpmn:script></bpmn:scriptTask>"#
        )));
        assert!(imported.model.is_none(), "{format}");
        let fatal = only(&imported, "CAMUNDA_SCRIPT_UNSUPPORTED");
        assert_eq!(fatal.severity, Some(Severity::Fatal));
        assert_eq!(fatal.element_id.as_deref(), Some("Task_1"));
    }
}

// ----- mapping table: multi-instance -----

// ----- mapping table: listeners, async, retries, properties -----

// ----- mapping table: conditions -----

// ----- hostile and foreign input -----

#[test]
fn an_overlong_expression_is_refused_without_a_panic() {
    let long = format!("${{{}}}", "a + ".repeat(200) + "a");
    assert!(long.len() > 512);
    let imported = import_camunda_xml(&gateway(&formal("", &long), &formal("", "${true}")));
    assert!(imported.model.is_none());
    let fatal = only(&imported, "CAMUNDA_EXPRESSION_REFUSED");
    assert!(fatal.message.contains("EXPR_TOO_LONG"), "{}", fatal.message);
}

#[test]
fn deep_nesting_is_bounded() {
    let depth = 5_000;
    let xml = format!(
        "{HEAD}<bpmn:process id=\"Process_1\">{}{}</bpmn:process></bpmn:definitions>",
        "<bpmn:subProcess>".repeat(depth),
        "</bpmn:subProcess>".repeat(depth)
    );
    let imported = import_camunda_xml(&xml);
    assert!(imported.model.is_none());
    assert!(
        imported
            .diagnostics
            .iter()
            .any(|d| d.fatal && d.message.contains("nesting")),
        "{:#?}",
        imported.diagnostics
    );
}

#[test]
fn oversize_empty_and_malformed_documents_are_fatal_not_panics() {
    let oversize = format!("{HEAD}<!--{}--></bpmn:definitions>", "x".repeat(600 * 1024));
    assert!(import_camunda_xml(&oversize).model.is_none());
    assert!(import_camunda_xml("").model.is_none());
    assert!(import_camunda_xml("<bpmn:definitions").model.is_none());
    let entity = format!("<!DOCTYPE d [<!ENTITY e \"x\">]>{HEAD}</bpmn:definitions>");
    let imported = import_camunda_xml(&entity);
    assert!(imported.model.is_none() && imported.diagnostics.iter().any(|d| d.fatal));
}

#[test]
fn a_flood_of_foreign_attributes_cannot_flood_the_diagnostics() {
    let attributes: String = (0..5_000)
        .map(|i| format!(" camunda:flag{i}=\"x\""))
        .collect();
    let imported = import_camunda_xml(&linear(&format!(
        r#"<bpmn:userTask id="Task_1"{attributes}/>"#
    )));
    assert!(
        imported.diagnostics.len() <= 1002,
        "{}",
        imported.diagnostics.len()
    );
    assert_eq!(
        only(&imported, "CAMUNDA_DIAGNOSTICS_TRUNCATED").severity,
        Some(Severity::Info)
    );
    assert!(imported.model.is_some());
}

// ----- the realistic mixed process and idempotency -----

fn mixed_process() -> String {
    process(
        r#"<bpmn:startEvent id="Start_1" camunda:formKey="start-form"><bpmn:outgoing>Flow_0</bpmn:outgoing></bpmn:startEvent>
        <bpmn:userTask id="Review_1" name="Review order" camunda:assignee="jkowalski" camunda:candidateGroups="sales" camunda:asyncBefore="true">
          <bpmn:documentation>Check the order</bpmn:documentation>
          <bpmn:extensionElements>
            <camunda:taskListener delegateExpression="${notifier}" event="create"/>
            <camunda:inputOutput><camunda:outputParameter name="verdict">${approved}</camunda:outputParameter></camunda:inputOutput>
          </bpmn:extensionElements>
          <bpmn:incoming>Flow_0</bpmn:incoming><bpmn:outgoing>Flow_1</bpmn:outgoing>
        </bpmn:userTask>
        <bpmn:exclusiveGateway id="Split_1"/>
        <bpmn:serviceTask id="Charge_1" name="Charge card" camunda:type="external" camunda:topic="charge-card" camunda:exclusive="false"/>
        <bpmn:serviceTask id="Notify_1" camunda:delegateExpression="${mailer}" camunda:resultVariable="mailId">
          <bpmn:extensionElements><camunda:failedJobRetryTimeCycle>R3/PT5M</camunda:failedJobRetryTimeCycle></bpmn:extensionElements>
        </bpmn:serviceTask>
        <bpmn:serviceTask id="Each_1" camunda:expression="${audit.log(item)}">
          <bpmn:multiInstanceLoopCharacteristics isSequential="true" camunda:collection="${lines}" camunda:elementVariable="item"/>
        </bpmn:serviceTask>
        <bpmn:scriptTask id="Calc_1" scriptFormat="juel" camunda:resultVariable="doubled"><bpmn:script>${total * 2}</bpmn:script></bpmn:scriptTask>
        <bpmn:exclusiveGateway id="Join_1"/>
        <bpmn:endEvent id="End_1"/>
        <bpmn:sequenceFlow id="Flow_0" sourceRef="Start_1" targetRef="Review_1"/>
        <bpmn:sequenceFlow id="Flow_1" sourceRef="Review_1" targetRef="Split_1"/>
        <bpmn:sequenceFlow id="Flow_High" name="over 100" sourceRef="Split_1" targetRef="Charge_1">
          <bpmn:conditionExpression xsi:type="bpmn:tFormalExpression">${total &gt; 100 &amp;&amp; approved}</bpmn:conditionExpression>
        </bpmn:sequenceFlow>
        <bpmn:sequenceFlow id="Flow_Low" sourceRef="Split_1" targetRef="Calc_1">
          <bpmn:conditionExpression xsi:type="bpmn:tFormalExpression">${total &lt;= 100}</bpmn:conditionExpression>
        </bpmn:sequenceFlow>
        <bpmn:sequenceFlow id="Flow_2" sourceRef="Charge_1" targetRef="Notify_1"/>
        <bpmn:sequenceFlow id="Flow_3" sourceRef="Notify_1" targetRef="Each_1"/>
        <bpmn:sequenceFlow id="Flow_4" sourceRef="Each_1" targetRef="Join_1"/>
        <bpmn:sequenceFlow id="Flow_5" sourceRef="Calc_1" targetRef="Join_1"/>
        <bpmn:sequenceFlow id="Flow_6" sourceRef="Join_1" targetRef="End_1"/>"#,
    )
}

#[test]
fn a_realistic_mixed_process_imports_with_the_expected_diagnostics() {
    let imported = import_camunda_xml_resolving(&mixed_process(), &|login| {
        (login == "jkowalski").then(|| "user-7".to_string())
    });
    let model = assert_clean_import(&imported);
    assert_eq!(model.process_name.as_deref(), Some("Order"));
    assert!(matches!(
        &node(model, "Review_1").kind,
        ProcessNodeKind::UserTask { assignee_user_id: Some(id), output_mapping, .. } if id == "user-7" && output_mapping.contains_key("verdict")
    ));
    assert_eq!(
        service_implementation(model, "Charge_1"),
        ServiceImplementation::Unbound {
            origin: "external:charge-card".into()
        }
    );
    assert_eq!(
        service_implementation(model, "Notify_1"),
        ServiceImplementation::Unbound {
            origin: "delegateExpression:${mailer}".into()
        }
    );
    // R3 counts the first run, so the cycle is two automatic retries five minutes apart.
    assert_eq!(retry_of(model, "Notify_1"), Some(ProcessRetryPolicy {
        max_attempts: 2, delay_seconds: 300, backoff: ProcessRetryBackoff::Fixed }));
    assert!(node(model, "Each_1").repeat.is_some());
    assert!(matches!(
        &node(model, "Calc_1").kind,
        ProcessNodeKind::ScriptTask { .. }
    ));
    // Code, owner and grade of every diagnostic the process must raise.
    let expect = [
        ("CAMUNDA_CANDIDATES_SKIPPED", "Review_1", Severity::Warning),
        ("CAMUNDA_FORM_SKIPPED", "Start_1", Severity::Warning),
        ("CAMUNDA_LISTENER_SKIPPED", "Review_1", Severity::Warning),
        (
            "CAMUNDA_GATEWAY_EVAL_SEMANTICS",
            "Split_1",
            Severity::Warning,
        ),
        (
            "CAMUNDA_MULTI_INSTANCE_ELEMENT_VARIABLE",
            "Each_1",
            Severity::Warning,
        ),
        (
            "CAMUNDA_MULTI_INSTANCE_OUTPUT_VARIABLE",
            "Each_1",
            Severity::Warning,
        ),
        ("CAMUNDA_HISTORY_TTL_IGNORED", "Process_1", Severity::Info),
    ];
    assert!(diagnostics(&imported, "CAMUNDA_ASSIGNEE_UNRESOLVED").is_empty());
    for (code, element, severity) in expect {
        let found = only(&imported, code);
        assert_eq!(found.element_id.as_deref(), Some(element), "{code}");
        assert_eq!(found.severity, Some(severity), "{code}");
    }
    let unbound = diagnostics(&imported, "CAMUNDA_SERVICE_UNBOUND");
    let mut owners: Vec<_> = unbound
        .iter()
        .map(|d| d.element_id.clone().unwrap())
        .collect();
    owners.sort();
    assert_eq!(owners, ["Charge_1", "Each_1", "Notify_1"]);
    assert!(unbound
        .iter()
        .all(|d| d.severity == Some(Severity::Warning)));
    let asyncs = diagnostics(&imported, "CAMUNDA_ASYNC_IGNORED");
    let mut owners: Vec<_> = asyncs
        .iter()
        .map(|d| d.element_id.clone().unwrap())
        .collect();
    owners.sort();
    assert_eq!(owners, ["Charge_1", "Review_1"]);
    assert!(asyncs.iter().all(|d| d.severity == Some(Severity::Info)));
    let kinds: Vec<_> = imported
        .translations
        .iter()
        .map(|t| t.kind.as_str())
        .collect();
    for (kind, count) in [
        ("condition", 2),
        ("script", 1),
        ("multi_instance_collection", 1),
        ("output_parameter", 1),
    ] {
        assert_eq!(
            kinds.iter().filter(|k| **k == kind).count(),
            count,
            "{kind} in {kinds:?}"
        );
    }
    // Several unbound steps are listed, none is hidden by the first.
    assert!(validate_model(model).is_err());
}

#[test]
fn camunda_import_export_strict_import_yields_an_equal_model() {
    let imported = import_camunda_xml_resolving(&mixed_process(), &|login| {
        (login == "jkowalski").then(|| "user-7".to_string())
    });
    let model = assert_clean_import(&imported);
    let xml = export_xml(model).expect("an imported draft exports");
    let (reimported, diagnostics) = import_xml(&xml);
    assert!(diagnostics.is_empty(), "{diagnostics:#?}");
    assert_eq!(reimported.as_ref(), Some(model));
    // The exported document is TentaFlow's own again: a second round changes nothing.
    assert_eq!(export_xml(reimported.as_ref().unwrap()).unwrap(), xml);
}

// ----- scope of variables written inside an embedded subprocess -----

// ----- strict reader and native steps -----

// ----- bounds -----

#[test]
fn login_lookups_are_capped_per_import_and_the_rest_stay_unresolved() {
    let tasks: String = (0..250)
        .map(|i| format!(r#"<bpmn:userTask id="T{i}" camunda:assignee="user{i}"/>"#))
        .collect();
    let flows: String = (0..250)
        .map(|i| {
            let from = if i == 0 {
                "Start_1".to_string()
            } else {
                format!("T{}", i - 1)
            };
            format!(r#"<bpmn:sequenceFlow id="F{i}" sourceRef="{from}" targetRef="T{i}"/>"#)
        })
        .collect();
    let xml = process(&format!(
        r#"<bpmn:startEvent id="Start_1"/>{tasks}<bpmn:endEvent id="End_1"/>{flows}<bpmn:sequenceFlow id="F_end" sourceRef="T249" targetRef="End_1"/>"#
    ));
    let calls = std::cell::Cell::new(0);
    let imported = import_camunda_xml_resolving(&xml, &|login| {
        calls.set(calls.get() + 1);
        Some(format!("id-{login}"))
    });
    // A model holds at most 128 nodes, so the document is refused afterwards;
    // the lookups, which happen while reading, are what is bounded.
    assert!(imported.model.is_none());
    assert_eq!(calls.get(), 200);
    assert_eq!(
        diagnostics(&imported, "CAMUNDA_ASSIGNEE_UNRESOLVED").len(),
        50
    );
}

// ----- hand-in of parent values, nested scopes, gateway race, depth, element variable -----

#[test]
fn deeply_nested_documents_are_refused_on_the_strict_path_without_a_stack_overflow() {
    for depth in [70usize, 200, 25_000] {
        let xml = format!(
            "{HEAD}{}{}</bpmn:definitions>",
            "<bpmn:x>".repeat(depth),
            "</bpmn:x>".repeat(depth)
        );
        let (model, diagnostics) = import_xml(&xml);
        assert!(model.is_none() && diagnostics[0].fatal, "{depth}");
        assert!(
            diagnostics[0].message.contains("nesting"),
            "{depth}: {}",
            diagnostics[0].message
        );
        let tolerant = import_camunda_xml(&xml);
        assert!(tolerant.model.is_none());
    }
}

// ----- timers, labels, positions, ids, names -----

// ----- zones per process, dates, interruptions, names -----

// ----- failedJobRetryTimeCycle -> retry policy -----

