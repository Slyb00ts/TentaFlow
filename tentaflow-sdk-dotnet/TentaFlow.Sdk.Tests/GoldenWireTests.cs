// ===== File: GoldenWireTests.cs - byte-for-byte compatibility with the Rust encoders =====
// golden/vectors.txt is produced by the Rust `tentaflow-sdk-spec` encoders.
// The N2 lines (handler_include_state, bind_ref_i18n*, panel_shell_n2_payload,
// panel_open_context_cursors, collection_delta_payload) and the N3 lines
// (bind_ref_collection_*, bind_ref_match, handler_list_* incl. handler_list_add_record,
// list_selected_path,
// list_horizontal, panel_open_context_ui_state, collection_query_no_presets,
// palette_decl_minimal, collection_decl_derived_plain, panel_shell_n3_payload)
// and the host-function lines (job_start_input, job_cancel_input,
// tool_register_input, user_info_output, alias_available_list_output,
// flow_invoke_input, flow_invocation_output, bus_consume_next_output) and the
// guest export inputs (tool_request, event_delivery) and the N4 RichEditor and
// DocHistory components (rich_editor_component, rich_editor_history_component,
// doc_history_component)
// come from tentaflow-sdk-spec/tests/dotnet_golden.rs, which asserts the same
// file on the Rust side; the sql_* lines come from the test in
// tentaflow-sdk-spec/src/protocol/sql.rs, event_publish_input and
// storage_list_output from the tests in protocol/events.rs and
// protocol/storage.rs. Every test rebuilds the same value with the C# SDK and
// compares the hex output.

#nullable enable

using System;
using System.Collections.Generic;
using System.IO;
using TentaFlow.Sdk;
using TentaFlow.Sdk.Components;
using Xunit;

namespace TentaFlow.Sdk.Tests;

public class GoldenWireTests
{
    private static readonly Dictionary<string, string> Vectors = LoadVectors();

    private static Dictionary<string, string> LoadVectors()
    {
        var path = Path.Combine(AppContext.BaseDirectory, "golden", "vectors.txt");
        var result = new Dictionary<string, string>();
        foreach (var line in File.ReadAllLines(path))
        {
            if (string.IsNullOrWhiteSpace(line))
            {
                continue;
            }
            var parts = line.Split(' ', 2);
            result[parts[0]] = parts[1].Trim();
        }
        return result;
    }

    private static string Hex(byte[] bytes) => Convert.ToHexStringLower(bytes);

    private static void AssertGolden(string name, byte[] actual)
    {
        Assert.Equal(Vectors[name], Hex(actual));
    }

    private static Text SampleText() => new()
    {
        Id = "txt-1",
        Content = Bind.Lit("Hello"),
        Style = TextStyle.Body,
        Tone = Tone.Primary,
        MaxLines = 3,
    };

    private static Heading SampleHeading()
    {
        var heading = new Heading
        {
            Id = "hd-1",
            Content = Bind.State(new StatePath().Key("title").Index(2)),
            Level = 2,
            TestId = "hd-test",
        };
        heading.Handlers = new HandlerMap(EventKind.Click, new HandlerBackend
        {
            ActionId = "do-it",
            Params = Value.MapOf(
                ("zz", Value.UInt(9)),
                ("aa", Value.Text("x"))),
            OnFailure = new FailurePolicyToast(),
        });
        return heading;
    }

    [Fact]
    public void StateSetInputMatchesRust()
    {
        AssertGolden(
            "state_set_input",
            SharedState.EncodeSetInput("k1", new byte[] { 1, 2, 250 }, StateTier.Durable));
    }

    [Fact]
    public void UiStreamBindInputMatchesRust()
    {
        AssertGolden(
            "ui_stream_bind_input",
            LlmStream.EncodeBindInput(
                7, StatePath.Keys("answer", "text"), StatePath.Keys("streaming"), 4,
                "search_done"));
    }

    [Fact]
    public void JobStartInputMatchesRust()
    {
        AssertGolden(
            "job_start_input",
            Jobs.EncodeStartInput(
                "delete-collection", Value.MapOf(("collection", Value.Text("c-1"))), "deleted"));
    }

    [Fact]
    public void ToolRegisterInputMatchesRust()
    {
        var parameters = Value.MapOf(
            ("type", Value.Text("object")),
            ("required", Value.Array(Value.Text("question"))));
        AssertGolden(
            "tool_register_input",
            Tools.EncodeRegisterInput("ask", "Pytanie do kolekcji", parameters, null, new[] { "rag" }));
    }

    [Fact]
    public void UserInfoOutputDecodes()
    {
        var user = Users.DecodeCurrent(Convert.FromHexString(Vectors["user_info_output"]));
        Assert.Equal("u-1", user.Id);
        Assert.Equal("jan", user.Username);
        Assert.Equal("Jan Kowalski", user.DisplayName);
        Assert.Null(user.Email);
        Assert.Equal(new[] { "sprzedaż" }, user.Groups);
    }

    /// <summary>The on_request input: params stay a text-keyed map.</summary>
    [Fact]
    public void ToolRequestDecodes()
    {
        var request = ToolRequest.Decode(Convert.FromHexString(Vectors["tool_request"]));
        Assert.Equal("ui.main.save", request.Tool);
        Assert.Equal("u-1", request.UserId);
        Assert.Equal("req-7", request.IdempotencyKey);
        Assert.Equal("hej", request.Param("text")!.AsText);
        Assert.Equal(7UL, request.Param("__panel_epoch")!.AsUInt);
        Assert.Null(request.Param("missing"));
    }

    /// <summary>The on_event input: an absent source user stays null.</summary>
    [Fact]
    public void EventDeliveryDecodes()
    {
        var delivery = EventDelivery.Decode(Convert.FromHexString(Vectors["event_delivery"]));
        Assert.Equal("go2.estop", delivery.EventType);
        Assert.Equal("go2", delivery.SourceAddon);
        Assert.Null(delivery.SourceUser);
        Assert.Equal(1_767_225_600_000L, delivery.TimestampMs);
        Assert.Equal(Value.MapOf(("latched", Value.Bool(true))).ToCborBytes(), delivery.Payload.ToCborBytes());
    }

    /// <summary>Enum fields are numbers, and an alias whose owner is missing has no optionals.</summary>
    [Fact]
    public void AvailableAliasListDecodes()
    {
        var list = Aliases.DecodeAvailable(
            Convert.FromHexString(Vectors["alias_available_list_output"]));
        Assert.Equal(2, list.Count);
        var llm = list[0];
        Assert.Equal("translator-llm", llm.AliasId);
        Assert.Equal("bielik-7b", llm.TargetModel);
        Assert.Equal(new[] { "chat", "generate" }, llm.Methods);
        Assert.Equal(AliasStrategy.RoundRobin, llm.Strategy);
        Assert.Equal(AliasGrantStatus.AutoGranted, llm.GrantStatus);
        Assert.Equal(AliasVisibility.Restricted, llm.Visibility);
        Assert.True(llm.IsUsable && llm.Active && !llm.Required);
        var stt = list[1];
        Assert.Null(stt.TargetModel);
        Assert.Null(stt.Strategy);
        Assert.Null(stt.Visibility);
        Assert.Equal(AliasGrantStatus.Pending, stt.GrantStatus);
        Assert.False(stt.IsUsable);
        Assert.True(stt.Required);
    }

    [Fact]
    public void FlowInvokeInputMatchesRust()
    {
        var input = Value.MapOf(("text", Value.Text("hello")), ("limit", Value.Int(-3)));
        AssertGolden("flow_invoke_input", Flows.EncodeInvokeInput("summarize", input, 5000));
    }

    /// <summary>The status is a number and the result a free-form value, never TOML text.</summary>
    [Fact]
    public void FlowInvocationOutputDecodes()
    {
        var inv = Flows.DecodeInvocation(Convert.FromHexString(Vectors["flow_invocation_output"]));
        Assert.Equal("inv-1", inv.InvocationId);
        Assert.Equal(FlowInvocationStatus.Completed, inv.Status);
        Assert.Equal("2026-01-01T00:00:01Z", inv.FinishedAt);
        Assert.Null(inv.Error);
        Assert.NotNull(inv.Result);
        Assert.Equal(
            Hex(Value.MapOf(("records", Value.Array(Value.UInt(7)))).ToCborBytes()),
            Hex(inv.Result!.ToCborBytes()));
    }

    [Fact]
    public void BusConsumeNextOutputDecodes()
    {
        var batch = BusConsumer.DecodeNextBatch(Convert.FromHexString(Vectors["bus_consume_next_output"]));
        Assert.Empty(batch.Records);
    }

    [Fact]
    public void JobCancelInputMatchesRust()
    {
        AssertGolden("job_cancel_input", Jobs.EncodeCancelInput("job-123-ab"));
    }

    [Fact]
    public void LlmGenerateInputMatchesRust()
    {
        var options = new LlmOptions
        {
            Task = LlmTask.Chat,
            System = "Be terse.",
            Temperature = 0.25,
            MaxTokens = 700,
            Reasoning = "none",
        };
        AssertGolden("llm_generate_input", Llm.EncodeGenerateInput("Hej", "rag-llm", options));
    }

    [Fact]
    public void HttpRequestInputMatchesRust()
    {
        var request = new HttpRequestSpec
        {
            Method = HttpMethod.Post,
            Url = "https://example.com/a",
            Body = new byte[] { (byte)'{', (byte)'}' },
            TimeoutMs = 5000,
        };
        request.Headers.Add(("Content-Type", "application/json"));
        AssertGolden("http_request_input", Http.EncodeRequest(request));
    }

    [Fact]
    public void EventPublishInputMatchesRust()
    {
        var payload = Value.MapOf(
            ("rtt_ms", Value.UInt(42)),
            ("battery_pct", Value.Float(87.5)));
        AssertGolden("event_publish_input", Events.EncodePublishInput("go2.telemetry", payload));
    }

    [Fact]
    public void StorageListOutputDecodes()
    {
        var keys = Storage.DecodeList(Convert.FromHexString(Vectors["storage_list_output"]));
        Assert.Equal(new[] { "cfg/a", "cfg/zażółć" }, keys);
    }

    private static SqlValue[] SqlAllKinds() => new SqlValue[]
    {
        SqlValue.Null, true, -300L, long.MaxValue, 1.5, "Łoś", new byte[] { 0xde, 0xad },
    };

    /// <summary>The sql_* host function wire, both directions, against tentaflow-sdk-spec protocol/sql.rs.</summary>
    [Fact]
    public void SqlWireMatchesRust()
    {
        AssertGolden("sql_params", Sql.EncodeParams(SqlAllKinds()));
        Assert.Empty(Sql.EncodeParams(Array.Empty<SqlValue>()));
        AssertGolden("sql_transaction_input", Sql.EncodeTransaction(new[]
        {
            new SqlStatement("DELETE FROM"),
            new SqlStatement("UPDATE t SET a=?, b=? WHERE c=?", SqlAllKinds()),
        }));

        var query = Sql.DecodeQuery(Convert.FromHexString(Vectors["sql_query_output"]));
        Assert.Equal(new[] { "id", "tags" }, query.Columns);
        Assert.Equal(2, query.Rows.Count);
        Assert.Equal(SqlAllKinds(), query.Rows[0]);
        Assert.Empty(query.Rows[1]);

        var one = Sql.DecodeQueryOne(Convert.FromHexString(Vectors["sql_query_one_output"]));
        Assert.Equal(new SqlValue[] { 1L, SqlValue.Null }, one);
        Assert.Null(Sql.DecodeQueryOne(Convert.FromHexString(Vectors["sql_query_one_empty"])));

        var exec = Sql.DecodeExec(Convert.FromHexString(Vectors["sql_exec_output"]));
        Assert.Equal(2UL, exec.RowsAffected);
        Assert.Equal(-65536L, exec.LastInsertId);
        Assert.Equal(12UL, Sql.DecodeTransaction(Convert.FromHexString(Vectors["sql_transaction_output"])));

        // An integer beyond i64 is refused, never rounded into a float.
        Assert.Throws<FormatException>(() =>
            Sql.DecodeQueryOne(Convert.FromHexString("a100811bffffffffffffffff")));
    }

    [Fact]
    public void TextComponentMatchesRust()
    {
        AssertGolden("text_component", SampleText().ToValue().ToCborBytes());
    }

    [Fact]
    public void RichEditorComponentMatchesRust()
    {
        var editor = new RichEditor
        {
            Id = "editor",
            DocPath = new StatePath().Key("editor"),
            ReadOnly = Bind.State("note", "read_only"),
            Placeholder = Bind.I18n("notes.editor.placeholder"),
            ModePath = new StatePath().Key("__ui").Key("editor_mode"),
            StatusPath = new StatePath().Key("__ui").Key("save_status"),
            LinkActionId = "open_link",
            LinkCollectionId = "notes",
            LinkTitleField = "title",
            LinkTargetPath = new StatePath().Key("__ui").Key("link_target"),
        };
        AssertGolden("rich_editor_component", editor.ToValue().ToCborBytes());
    }

    [Fact]
    public void RichEditorHistoryAndDocHistoryMatchRust()
    {
        var editor = new RichEditor
        {
            Id = "editor",
            DocPath = new StatePath().Key("editor"),
            AsideSlot = "note-aside",
            MetaSlot = "note-meta",
            VersionPath = new StatePath().Key("__ui").Key("version"),
            DictationDisabledReason = Bind.I18n("notes.editor.dictation_unbound"),
            FocusPath = new StatePath().Key("__ui").Key("editor_focus"),
        };
        AssertGolden("rich_editor_history_component", editor.ToValue().ToCborBytes());
        var history = new DocHistory
        {
            Id = "history",
            DocPath = new StatePath().Key("editor"),
            VersionPath = new StatePath().Key("__ui").Key("version"),
        };
        AssertGolden("doc_history_component", history.ToValue().ToCborBytes());
    }

    [Fact]
    public void HeadingWithHandlerMatchesRust()
    {
        AssertGolden("heading_with_handler", SampleHeading().ToValue().ToCborBytes());
    }

    [Fact]
    public void PanelShellPayloadMatchesRust()
    {
        var shell = new PanelShell
        {
            AddonId = "hello-dotnet",
            PanelId = "main",
            PanelEpoch = 7,
            Layout = new Stack
            {
                Id = "root",
                Gap = Spacing.Md,
                Align = FlexAlign.Stretch,
                Children = new List<Component> { SampleText(), SampleHeading() },
            },
            Slots = new List<SlotDecl>
            {
                new()
                {
                    Id = "content",
                    Semantics = SlotSemantics.MainContent,
                    DefaultState = SlotDefault.Loading,
                    CachePolicy = CachePolicy.TtlSeconds(60),
                    Visibility = SlotVisibility.Always,
                },
            },
            InitialState = new List<StateEntry>
            {
                new(StatePath.Keys("count"), Value.UInt(42)),
            },
        };
        AssertGolden("panel_shell_payload", UiPayloadEncoder.Encode(shell));
    }

    [Fact]
    public void SlotContentPayloadMatchesRust()
    {
        var slot = new SlotContent
        {
            AddonId = "hello-dotnet",
            PanelId = "main",
            PanelEpoch = 7,
            SlotId = "content",
            Fragment = SampleText(),
            StateOverlay = new List<StateEntry>
            {
                new(StatePath.Keys("ready"), Value.Bool(true)),
            },
        };
        AssertGolden("slot_content_payload", UiPayloadEncoder.Encode(slot));
    }

    [Fact]
    public void StatePatchPayloadMatchesRust()
    {
        var patch = new StatePatch
        {
            AddonId = "hello-dotnet",
            PanelId = "main",
            PanelEpoch = 7,
            BaseRevision = 3,
            NewRevision = 4,
            Ops = new List<PatchOp>
            {
                new()
                {
                    Path = StatePath.Keys("count"),
                    Op = new PatchOpKindIncrement { Delta = -2 },
                },
                new()
                {
                    Path = StatePath.Keys("items"),
                    Op = new PatchOpKindAppendArray { Value = Value.Text("new") },
                },
                new()
                {
                    Path = StatePath.Keys("tmp"),
                    Op = new PatchOpKindDelete(),
                },
            },
        };
        AssertGolden("state_patch_payload", UiPayloadEncoder.Encode(patch));
    }

    [Fact]
    public void MixedValueMatchesRust()
    {
        var value = Value.Map(new List<KeyValuePair<Value, Value>>
        {
            new(Value.Text("bbb"), Value.Float(1.5)),
            new(Value.Text("a"), Value.Int(-7)),
            new(Value.UInt(3), Value.Array(
                Value.Null(),
                Value.Bool(false),
                Value.Bytes(new byte[] { 0xde, 0xad }))),
        });
        AssertGolden("mixed_value", value.ToCborBytes());
    }

    [Fact]
    public void RawComponentMatchesRust()
    {
        var raw = new RawComponent { Tag = 0x0001, Id = "r" };
        raw.Fields.Set(5, Value.UInt(1));
        raw.Fields.Set(0, Value.Text("z"));
        AssertGolden("raw_component", raw.ToValue().ToCborBytes());
    }

    // ---- N2 (golden lines produced by tentaflow-sdk-spec/tests/dotnet_golden.rs) ----

    private static HandlerBackend IncludeStateHandler() => new()
    {
        ActionId = "open",
        Params = Value.MapOf(("id", Value.Text("n1"))),
        OnFailure = new FailurePolicyToast(),
        Lane = ActionLane.Latest,
        IncludeState = new List<StatePath> { StatePath.Ui("tab"), StatePath.Ui("split") },
    };

    private static Text BodyText(string id, BindRef content) => new()
    {
        Id = id,
        Content = content,
        Style = TextStyle.Body,
    };

    [Fact]
    public void ClientHandlerAndPathConditionMatchRust()
    {
        var handler = new HandlerClient
        {
            Handler = "toggle_tree",
            Params = Value.MapOf(("id", Value.Text("f1"))),
            IncludeState = new List<StatePath> { StatePath.Ui("tree_expanded") },
        };
        AssertGolden("handler_client", handler.ToValue().ToCborBytes());
        var condition = new StateConditionEqualsPath
        {
            Path = StatePath.Ui("active_tab"),
            Other = StatePath.Item("id"),
        };
        AssertGolden("state_condition_equals_path", condition.ToValue().ToCborBytes());
    }

    [Fact]
    public void UiDeclAlwaysWritesPersistShapes()
    {
        // Spec §4.6: key 2 is on the wire even when nothing is persisted.
        Assert.Equal("a3008001800280", Hex(new UiDecl().ToValue().ToCborBytes()));
    }

    [Fact]
    public void ClientSlotAndPersistShapesMatchRust()
    {
        var tabId = PersistShape.OneOf(PersistShape.Id, PersistShape.Enum("search", "graph"));
        var shell = new PanelShell
        {
            AddonId = "hello-dotnet",
            PanelId = "main",
            PanelEpoch = 7,
            Layout = BodyText("title", Bind.I18n("notes.title")),
            Slots = new List<SlotDecl>
            {
                new()
                {
                    Id = "tree",
                    Semantics = SlotSemantics.SidePanel,
                    Owner = SlotOwner.Client,
                },
            },
            Ui = new UiDecl
            {
                Persist = new List<StatePath>
                {
                    StatePath.Ui("tabs"),
                    StatePath.Ui("tree_expanded"),
                    StatePath.Ui("ph"),
                },
                PersistShapes = new List<PersistShape>
                {
                    PersistShape.Records(12,
                        new PersistField { Key = "id", Shape = tabId },
                        new PersistField { Key = "kind", Shape = PersistShape.Enum("note", "search") }),
                    PersistShape.List(256, PersistShape.Id),
                    PersistShape.Record(
                        new PersistField { Key = "side", Shape = PersistShape.Bool, Optional = true }),
                },
            },
        };
        AssertGolden("panel_shell_client_slot", UiPayloadEncoder.Encode(shell));
    }

    [Fact]
    public void DocumentKeysOfEditorAndHistoryMatchRust()
    {
        var editor = new RichEditor
        {
            Id = "editor",
            DocPath = new StatePath().Key("editor"),
            DocId = Bind.State(StatePath.Ui("active_tab")),
            Writable = Bind.Lit(Value.Bool(true)),
            HandlesPath = StatePath.Ui("doc_handles"),
            VersionMapPath = StatePath.Ui("versions"),
            PendingTitle = Bind.State("draft", "title"),
            AccessPath = StatePath.Ui("doc_access"),
            ReissueActionId = "reissue_doc",
            CreatingPath = StatePath.Ui("creating"),
            CreateActionId = "create_note",
        };
        AssertGolden("rich_editor_doc_component", editor.ToValue().ToCborBytes());
        var history = new DocHistory
        {
            Id = "history",
            DocPath = new StatePath().Key("editor"),
            VersionPath = StatePath.Ui("version"),
            DocId = Bind.State(StatePath.Ui("active_tab")),
            HandlesPath = StatePath.Ui("doc_handles"),
            VersionMapPath = StatePath.Ui("versions"),
        };
        AssertGolden("doc_history_doc_component", history.ToValue().ToCborBytes());
    }

    [Fact]
    public void HandlerIncludeStateMatchesRust()
    {
        AssertGolden("handler_include_state", IncludeStateHandler().ToValue().ToCborBytes());
    }

    [Fact]
    public void EmptyIncludeStateKeepsPreN2HandlerBytes()
    {
        var withEmpty = SampleHeading();
        withEmpty.Handlers = new HandlerMap(EventKind.Click, new HandlerBackend
        {
            ActionId = "do-it",
            Params = Value.MapOf(
                ("zz", Value.UInt(9)),
                ("aa", Value.Text("x"))),
            OnFailure = new FailurePolicyToast(),
            IncludeState = new List<StatePath>(),
        });
        AssertGolden("heading_with_handler", withEmpty.ToValue().ToCborBytes());
    }

    [Fact]
    public void BindRefI18nMatchesRust()
    {
        var bind = Bind.I18n(
            "notes.count",
            Bind.Arg("count", Bind.Item("count")),
            Bind.Arg("who", Value.Text("Ala")));
        AssertGolden("bind_ref_i18n", bind.ToValue().ToCborBytes());
    }

    [Fact]
    public void BindRefI18nWithoutArgsOmitsTheKey()
    {
        AssertGolden("bind_ref_i18n_no_args", Bind.I18n("notes.title").ToValue().ToCborBytes());
        var explicitEmpty = new BindRefI18n { Key = "notes.title", Args = new List<I18nArg>() };
        AssertGolden("bind_ref_i18n_no_args", explicitEmpty.ToValue().ToCborBytes());
    }

    [Fact]
    public void PanelShellN2PayloadMatchesRust()
    {
        var shell = new PanelShell
        {
            AddonId = "hello-dotnet",
            PanelId = "main",
            PanelEpoch = 7,
            Layout = BodyText("title", Bind.I18n("notes.title")),
            Ui = new UiDecl
            {
                Defaults = new List<StateEntry> { new(StatePath.Ui("tab"), Value.Text("list")) },
                Persist = new List<StatePath> { StatePath.Ui("split") },
                PersistShapes = new List<PersistShape>
                {
                    PersistShape.Record(
                        new PersistField { Key = "kind", Shape = PersistShape.Enum("px") },
                        new PersistField { Key = "value", Shape = PersistShape.Int(0, 10_000) }),
                },
            },
            Templates = new List<TemplateDecl>
            {
                new() { Id = "row", Root = BodyText("row-title", Bind.Item("title")) },
            },
            Collections = new List<CollectionDecl> { new() { Id = "rows", MaxItems = 10_000 } },
            I18n = new I18nTable
            {
                Locale = "pl-PL",
                // Inserted out of canonical order on purpose.
                Texts = new Dictionary<string, string>
                {
                    ["notes.title"] = "Notatki",
                    ["a"] = "{count|notatka|notatki|notatek}",
                },
            },
            Shortcuts = new List<ShortcutDecl>
            {
                new()
                {
                    Chord = "Mod+Shift+F",
                    Handler = new HandlerLocal
                    {
                        Action = new LocalActionToggle { Path = StatePath.Ui("focus") },
                    },
                },
            },
        };
        AssertGolden("panel_shell_n2_payload", UiPayloadEncoder.Encode(shell));
    }

    private static PanelOpenContext SampleOpenContext() => new()
    {
        UserId = "u-1",
        Locale = "pl-PL",
        Theme = "dark",
        Viewport = new Viewport { WidthPx = 1280, HeightPx = 800, Density = 2.0 },
        PrefersHighContrast = true,
        AssignedEpoch = 9,
        CollectionCursors = new List<CollectionCursor> { new() { CollectionId = "rows", Seq = 17 } },
    };

    [Fact]
    public void PanelOpenContextCursorsMatchRust()
    {
        AssertGolden("panel_open_context_cursors", SampleOpenContext().ToValue().ToCborBytes());
    }

    [Fact]
    public void PanelOpenContextUiStateMatchesRust()
    {
        var ctx = SampleOpenContext();
        ctx.CollectionCursors = new List<CollectionCursor>();
        ctx.UiState = new List<StateEntry>
        {
            new(StatePath.Ui("active_tab"), Value.Text("n1")),
            new(StatePath.Ui("tabs"), Value.Array(new List<Value>
            {
                Value.Map(new List<KeyValuePair<Value, Value>>
                {
                    new(Value.Text("id"), Value.Text("n1")),
                    new(Value.Text("kind"), Value.Text("note")),
                }),
            })),
        };
        AssertGolden("panel_open_context_ui_state", ctx.ToValue().ToCborBytes());
        var back = PanelOpenContext.Decode(Convert.FromHexString(Vectors["panel_open_context_ui_state"]));
        Assert.Equal("n1", back.UiValue("__ui.active_tab")!.AsText);
        Assert.Single(back.UiValue("__ui.tabs")!.AsArray);
    }

    [Fact]
    public void PanelOpenContextDecodesRustBytes()
    {
        var ctx = PanelOpenContext.Decode(Convert.FromHexString(Vectors["panel_open_context_cursors"]));
        Assert.Equal("u-1", ctx.UserId);
        Assert.Equal("pl-PL", ctx.Locale);
        Assert.Equal(1280u, ctx.Viewport.WidthPx);
        Assert.Equal(2.0, ctx.Viewport.Density);
        Assert.Null(ctx.DeepLink);
        Assert.True(ctx.PrefersHighContrast);
        Assert.Equal(9ul, ctx.AssignedEpoch);
        Assert.Equal(17ul, ctx.CursorOf("rows"));
        Assert.Null(ctx.CursorOf("other"));
        Assert.Equal(Vectors["panel_open_context_cursors"], Hex(ctx.ToValue().ToCborBytes()));
    }

    [Fact]
    public void PanelOpenContextWithoutCursorsOmitsKey8()
    {
        var ctx = SampleOpenContext();
        ctx.CollectionCursors.Clear();
        var bytes = ctx.ToValue().ToCborBytes();
        Assert.Equal(0xa7, bytes[0]);
        Assert.Empty(PanelOpenContext.Decode(bytes).CollectionCursors);
    }

    private static Value Item(string id, string title, ulong count) => Value.MapOf(
        ("id", Value.Text(id)),
        ("title", Value.Text(title)),
        ("count", Value.UInt(count)));

    [Fact]
    public void CollectionDeltaPayloadMatchesRust()
    {
        var delta = new CollectionDelta
        {
            AddonId = "hello-dotnet",
            PanelId = "main",
            PanelEpoch = 7,
            CollectionId = "rows",
            BaseSeq = 4,
            Seq = 5,
            Upserts = new List<Value> { Item("a", "Żółw", 2), Item("b", "Notatka", 0) },
            Removes = new List<string> { "c" },
            FinalChunk = true,
        };
        AssertGolden("collection_delta_payload", UiPayloadEncoder.Encode(delta));
    }

    [Fact]
    public void SmallUpdateChunksIntoTheSingleRustDelta()
    {
        var chunks = CollectionDelta.Chunk(
            "hello-dotnet", "main", 7, "rows", 4,
            new List<Value> { Item("a", "Żółw", 2), Item("b", "Notatka", 0) },
            new List<string> { "c" },
            reset: false);
        Assert.Single(chunks);
        AssertGolden("collection_delta_payload", UiPayloadEncoder.Encode(chunks[0]));
    }

    [Fact]
    public void ShellWithoutN2FieldsKeepsLegacyBytes()
    {
        // Empty lists and null Ui/I18n must not add keys 7-11.
        var shell = new PanelShell
        {
            AddonId = "hello-dotnet",
            PanelId = "main",
            PanelEpoch = 7,
            Layout = new Stack
            {
                Id = "root",
                Gap = Spacing.Md,
                Align = FlexAlign.Stretch,
                Children = new List<Component> { SampleText(), SampleHeading() },
            },
            Slots = new List<SlotDecl>
            {
                new()
                {
                    Id = "content",
                    Semantics = SlotSemantics.MainContent,
                    DefaultState = SlotDefault.Loading,
                    CachePolicy = CachePolicy.TtlSeconds(60),
                    Visibility = SlotVisibility.Always,
                },
            },
            InitialState = new List<StateEntry>
            {
                new(StatePath.Keys("count"), Value.UInt(42)),
            },
            Templates = new List<TemplateDecl>(),
            Collections = new List<CollectionDecl>(),
            Shortcuts = new List<ShortcutDecl>(),
        };
        AssertGolden("panel_shell_payload", UiPayloadEncoder.Encode(shell));
    }

    // ---- N3 (S1-S9) ----

    private static QueryCondition Trashed(bool value) =>
        Bind.Where("trashed", QueryOp.Eq, Value.Bool(value));

    private static Handler ListAddHandler() => new HandlerLocal
    {
        Action = new LocalActionListAdd
        {
            Path = StatePath.Ui("tabs"),
            Value = Bind.Item("id"),
            MaxLen = 12,
            SelectPath = StatePath.Ui("active_tab"),
        },
    };

    private static Handler ListMoveHandler() => new HandlerLocal
    {
        Action = new LocalActionListMove
        {
            Path = StatePath.Ui("tabs"),
            Value = Bind.State(StatePath.Ui("active_tab")),
            Delta = -1,
        },
    };

    private static Handler ListReplaceHandler() => new HandlerLocal
    {
        Action = new LocalActionListReplace
        {
            Path = StatePath.Ui("tabs"),
            Old = Bind.State(StatePath.Ui("active_tab")),
            Value = Bind.Item("id"),
            MaxLen = 12,
            SelectPath = StatePath.Ui("active_tab"),
        },
    };

    private static QuerySortKey SortKey(string field, SortDirection direction) =>
        new() { Field = field, Direction = direction };

    private static List TagList() => new()
    {
        Id = "tags",
        ItemsPath = StatePath.Keys("tags"),
        ItemTemplateId = "tag-row",
        Density = Density.Compact,
        CollectionId = "tags",
        Query = new CollectionQuery
        {
            Sort = new List<QuerySortKey> { SortKey("count", SortDirection.Desc) },
            SortPresets = new List<QuerySortPreset>
            {
                new() { Id = "popular", Sort = new List<QuerySortKey> { SortKey("count", SortDirection.Desc) } },
                new() { Id = "name", Sort = new List<QuerySortKey> { SortKey("id", SortDirection.Asc) } },
            },
            SortPresetPath = StatePath.Ui("tag_sort"),
        },
        SelectedPath = StatePath.Ui("tag"),
    };

    [Fact]
    public void BindRefCollectionCountMatchesRust()
    {
        AssertGolden("bind_ref_collection_count",
            Bind.CollectionCount("notes", Trashed(true)).ToValue().ToCborBytes());
    }

    [Fact]
    public void BindRefCollectionCountWithoutConditionsOmitsTheKey()
    {
        AssertGolden("bind_ref_collection_count_all",
            Bind.CollectionCount("notes").ToValue().ToCborBytes());
        var explicitEmpty = new BindRefCollectionCount
        {
            CollectionId = "notes",
            Conditions = new List<QueryCondition>(),
        };
        AssertGolden("bind_ref_collection_count_all", explicitEmpty.ToValue().ToCborBytes());
    }

    [Fact]
    public void BindRefCollectionFieldMatchesRust()
    {
        AssertGolden("bind_ref_collection_field",
            Bind.CollectionField("notes", "__ui.active_tab", "title").ToValue().ToCborBytes());
        AssertGolden("bind_ref_collection_field",
            Bind.CollectionField("notes", StatePath.Ui("active_tab"), "title").ToValue().ToCborBytes());
    }

    [Fact]
    public void ListOperationHandlersMatchRust()
    {
        AssertGolden("handler_list_add", ListAddHandler().ToValue().ToCborBytes());
        AssertGolden("handler_list_move", ListMoveHandler().ToValue().ToCborBytes());
        AssertGolden("handler_list_replace", ListReplaceHandler().ToValue().ToCborBytes());
        AssertGolden(
            "handler_flush_debounce",
            new HandlerLocal { Action = new LocalActionFlushDebounce() }.ToValue().ToCborBytes());
        var remove = new HandlerLocal
        {
            Action = new LocalActionListRemove
            {
                Path = StatePath.Ui("tabs"),
                Value = Bind.Item("id"),
                SelectPath = StatePath.Ui("active_tab"),
            },
        };
        AssertGolden("handler_list_remove", remove.ToValue().ToCborBytes());
    }

    [Fact]
    public void BindRefMatchMatchesRust()
    {
        var label = Bind.Match(
            Bind.Item("kind"),
            Bind.Match(
                Bind.CollectionField("notes", StatePath.Item("id"), "id"),
                Bind.CollectionField("notes", StatePath.Item("id"), "title"),
                (Value.Null(), Bind.Lit("Draft"))),
            (Value.Text("search"), Bind.I18n("notes.search")));
        AssertGolden("bind_ref_match", label.ToValue().ToCborBytes());
    }

    [Fact]
    public void ListAddWithARecordMatchesRust()
    {
        var add = new HandlerLocal
        {
            Action = new LocalActionListAdd
            {
                Path = StatePath.Ui("tabs"),
                Value = Bind.Record(("id", Bind.Item("id")), ("kind", Bind.Lit("note"))),
                MaxLen = 12,
                SelectPath = StatePath.Ui("active_tab"),
            },
        };
        AssertGolden("handler_list_add_record", add.ToValue().ToCborBytes());
    }

    [Fact]
    public void HorizontalListMatchesRust()
    {
        var tabs = new List
        {
            Id = "tabs",
            ItemsPath = StatePath.Ui("tabs"),
            ItemTemplateId = "tab",
            Density = Density.Compact,
            SelectedPath = StatePath.Ui("active_tab"),
            Orientation = ListOrientation.Horizontal,
        };
        AssertGolden("list_horizontal", tabs.ToValue().ToCborBytes());
    }

    [Fact]
    public void ButtonWithIconOnTopMatchesRust()
    {
        var button = new Button
        {
            Id = "mode",
            Variant = ButtonVariant.Ghost,
            Tone = Tone.Neutral,
            Label = Bind.Lit("Notatki"),
            IconLeading = new IconRefNamed { Name = IconName.Add },
            Size = ButtonSize.Sm,
            Density = Density.Compact,
            IconPosition = ButtonIconPosition.Top,
        };
        AssertGolden("button_icon_top", button.ToValue().ToCborBytes());
    }

    [Fact]
    public void ResponsiveSheetMatchesRust()
    {
        var box = new Box
        {
            Id = "ctx",
            Responsive = new System.Collections.Generic.List<ResponsiveRule>
            {
                new ResponsiveRule
                {
                    MaxWidth = new ContainerWidthPx { Value = 720 },
                    HiddenUnless = StatePath.Ui("ph", "ctx"),
                    Sheet = SheetDetent.Medium,
                    Wrap = true,
                },
            },
        };
        AssertGolden("box_responsive_sheet", box.ToValue().ToCborBytes());
    }

    [Fact]
    public void SearchBoxIconMatchesRust()
    {
        var box = new SearchBox
        {
            Id = "filter",
            BindPath = StatePath.Ui("filter"),
            Placeholder = Bind.I18n("notes.filter"),
            DebounceMs = 150,
            Variant = SearchVariant.Subtle,
            Icon = IconName.Filter,
        };
        AssertGolden("search_box_filter", box.ToValue().ToCborBytes());
    }

    [Fact]
    public void ChipPrefixMatchesRust()
    {
        var chip = new Chip
        {
            Id = "tag",
            Variant = ChipVariant.Raised,
            Tone = Tone.Neutral,
            Label = Bind.Lit("projekt"),
            Prefix = new ChipPrefix { Text = "#", Tone = Tone.Tag },
        };
        AssertGolden("chip_tag_prefix", chip.ToValue().ToCborBytes());
    }

    [Fact]
    public void ListWithSelectedPathAndSortPresetsMatchesRust()
    {
        AssertGolden("list_selected_path", TagList().ToValue().ToCborBytes());
    }

    [Fact]
    public void CollectionQueryWithEmptySortPresetsOmitsTheKey()
    {
        // Rust skips an empty sort_presets Vec, so null and [] must both
        // encode without key 4.
        var omitted = new CollectionQuery
        {
            Sort = new List<QuerySortKey> { SortKey("count", SortDirection.Desc) },
        };
        var explicitEmpty = new CollectionQuery
        {
            Sort = new List<QuerySortKey> { SortKey("count", SortDirection.Desc) },
            SortPresets = new List<QuerySortPreset>(),
        };
        AssertGolden("collection_query_no_presets", omitted.ToValue().ToCborBytes());
        AssertGolden("collection_query_no_presets", explicitEmpty.ToValue().ToCborBytes());
    }

    [Fact]
    public void PaletteWithoutBackendMatchesRust()
    {
        var palette = new PaletteDecl
        {
            Commands = new List<PaletteCommand>
            {
                new()
                {
                    Id = "close",
                    Label = Bind.I18n("notes.close"),
                    Handler = new HandlerLocal { Action = new LocalActionNoop() },
                },
            },
        };
        AssertGolden("palette_decl_minimal", palette.ToValue().ToCborBytes());
    }

    [Fact]
    public void DerivedCollectionWithoutConditionsMatchesRust()
    {
        var decl = new CollectionDecl
        {
            Id = "tags",
            MaxItems = 500,
            Derive = new CollectionDerive { Source = "notes", Field = "tags" },
        };
        Assert.True(decl.IsDerived);
        AssertGolden("collection_decl_derived_plain", decl.ToValue().ToCborBytes());
    }

    [Fact]
    public void PanelShellN3PayloadMatchesRust()
    {
        var shell = new PanelShell
        {
            AddonId = "hello-dotnet",
            PanelId = "main",
            PanelEpoch = 7,
            Layout = TagList(),
            Collections = new List<CollectionDecl>
            {
                new() { Id = "notes", MaxItems = 10_000 },
                new()
                {
                    Id = "tags",
                    MaxItems = 500,
                    Derive = new CollectionDerive
                    {
                        Source = "notes",
                        Field = "tags",
                        Conditions = new List<QueryCondition> { Trashed(false) },
                    },
                },
            },
            Shortcuts = new List<ShortcutDecl>
            {
                new() { Chord = "Mod+Backslash", Handler = ListMoveHandler() },
            },
            Palette = new PaletteDecl
            {
                Sources = new List<PaletteSource>
                {
                    new()
                    {
                        Id = "notes",
                        Label = Bind.I18n("notes.palette.notes"),
                        CollectionId = "notes",
                        TitleField = "title",
                        SubtitleField = "folder_name",
                        Conditions = new List<QueryCondition> { Trashed(false) },
                        Handler = ListAddHandler(),
                    },
                    new()
                    {
                        Id = "tags",
                        Label = Bind.I18n("notes.palette.tags"),
                        CollectionId = "tags",
                        TitleField = CollectionLimits.ItemIdField,
                        Handler = new HandlerLocal
                        {
                            Action = new LocalActionSetState
                            {
                                Path = StatePath.Ui("tag"),
                                Value = Value.Text("x"),
                            },
                        },
                    },
                },
                Commands = new List<PaletteCommand>
                {
                    new()
                    {
                        Id = "new-note",
                        Label = Bind.I18n("notes.palette.new"),
                        Handler = new HandlerBackend
                        {
                            ActionId = "new_note",
                            OnFailure = new FailurePolicyToast(),
                        },
                    },
                },
                Backend = new PaletteBackend
                {
                    Label = Bind.I18n("notes.palette.fts"),
                    ActionId = "palette_fts",
                    ResultsPath = StatePath.Keys("palette", "fts"),
                    MinQueryChars = 2,
                    Handler = ListAddHandler(),
                },
            },
        };
        AssertGolden("panel_shell_n3_payload", UiPayloadEncoder.Encode(shell));
    }

    [Fact]
    public void ShortcutInEditableMatchesRust()
    {
        var shortcut = new ShortcutDecl
        {
            Chord = "Escape",
            Handler = new HandlerLocal
            {
                Action = new LocalActionToggle { Path = StatePath.Ui("focus") },
            },
            InEditable = true,
        };
        AssertGolden("shortcut_in_editable", shortcut.ToValue().ToCborBytes());
        // False stays off the wire, as in Rust: two keys.
        shortcut.InEditable = false;
        Assert.Equal(2, shortcut.ToValue().AsMap.Count);
    }

    [Fact]
    public void ValueDecodeRoundTripsGoldenBytes()
    {
        foreach (var (name, hex) in Vectors)
        {
            var bytes = Convert.FromHexString(hex);
            var reader = new TentaFlow.Sdk.Cbor.CborReader(bytes);
            var value = Value.Decode(reader);
            // Skip [tag, body] payloads whose FieldMap ordering is
            // normalization-sensitive; scalar/map goldens must re-encode
            // to identical bytes through the canonical writer.
            if (name is "mixed_value" or "state_set_input" or "raw_component"
                or "text_component" or "heading_with_handler" or "handler_include_state"
                or "bind_ref_i18n" or "bind_ref_i18n_no_args" or "panel_open_context_cursors"
                or "bind_ref_collection_count" or "bind_ref_collection_count_all"
                or "bind_ref_collection_field" or "handler_list_add" or "handler_list_remove"
                or "handler_list_move" or "handler_flush_debounce" or "bind_ref_match" or "handler_list_add_record" or "palette_decl_minimal" or "collection_decl_derived_plain")
            {
                Assert.Equal(hex, Hex(value.ToCborBytes()));
            }
            Assert.True(reader.AtEnd, $"{name}: trailing bytes after decode");
        }
    }
}
