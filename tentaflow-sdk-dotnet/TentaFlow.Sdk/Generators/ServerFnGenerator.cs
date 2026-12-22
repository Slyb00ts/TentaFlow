// ===== File: ServerFnGenerator.cs - exports and descriptor of [ServerFn] methods (SPEC §3.8) =====
// For every `[ServerFn]` method of the compilation the generator emits the
// export `tf_srv__<name>` (and `tf_auth__<name>` for a mutation) through
// [UnmanagedCallersOnly], which NativeAOT exports from the addon module, and
// one descriptor element per function, the same canonical CBOR the Rust
// `#[server]` macro puts in its link section:
//   {0: name, 1: lane, 2: max_arg_bytes, 3: max_reply_bytes, 4: mutates, 5?: rate_per_s}
// C# has no link sections, so the concatenated elements (name order) go as
// hex on the first line of the generated source, which is always emitted,
// also empty, and build/TentaFlow.ServerFns.targets writes them to
// `server_fns.cbor` next to the published module. Any invalid declaration is
// a compile error, so a module never carries a descriptor that disagrees
// with its exports.

#nullable enable

using System;
using System.Collections.Generic;
using System.Collections.Immutable;
using System.Linq;
using System.Text;
using Microsoft.CodeAnalysis;
using Microsoft.CodeAnalysis.CSharp.Syntax;

namespace TentaFlow.Sdk.Generators;

[Generator(LanguageNames.CSharp)]
public sealed class ServerFnGenerator : IIncrementalGenerator
{
    private const string AttributeName = "TentaFlow.Sdk.ServerFnAttribute";
    private const string ServerCxType = "TentaFlow.Sdk.ServerCx";
    private const string ValueType = "TentaFlow.Sdk.Components.Value";
    private const string ResultType = "TentaFlow.Sdk.ServerFnResult";

    /// <summary>First line of the generated source; read by TentaFlow.ServerFns.targets.</summary>
    private const string DescriptorMarker = "// tentaflow.server_fns: ";

    private const int DefaultMaxArgBytes = 16 * 1024;
    private const int DefaultMaxReplyBytes = 32 * 1024;
    private const int MaxArgBytes = 512 * 1024;
    private const int MaxReplyBytes = 64 * 1024;
    private const int MaxFunctions = 256;
    private const int LaneStream = 2;

    private static DiagnosticDescriptor Rule(string id, string title) =>
        new(id, title, "{0}", "TentaFlow.ServerFn", DiagnosticSeverity.Error, isEnabledByDefault: true);

    private static readonly DiagnosticDescriptor Signature =
        Rule("TFSF001", "[ServerFn] signature");
    private static readonly DiagnosticDescriptor Bounds =
        Rule("TFSF002", "[ServerFn] bounds");
    private static readonly DiagnosticDescriptor ReplayRule =
        Rule("TFSF003", "[ServerFn] replay");
    private static readonly DiagnosticDescriptor NameRule =
        Rule("TFSF004", "[ServerFn] name");

    private sealed class Function
    {
        public string Name = "";
        public string Method = "";
        public int Lane;
        public int MaxArg = DefaultMaxArgBytes;
        public int MaxReply = DefaultMaxReplyBytes;
        public bool Mutates;
        public string? Replay;
        public int Rate;
        public List<Diagnostic> Errors = new();
    }

    public void Initialize(IncrementalGeneratorInitializationContext context)
    {
        var functions = context.SyntaxProvider.ForAttributeWithMetadataName(
            AttributeName,
            static (node, _) => node is MethodDeclarationSyntax,
            static (ctx, _) => Read((IMethodSymbol)ctx.TargetSymbol, ctx.Attributes[0]));
        context.RegisterSourceOutput(functions.Collect(), Emit);
    }

    private static Function Read(IMethodSymbol method, AttributeData attribute)
    {
        var location = method.Locations.FirstOrDefault() ?? Location.None;
        var f = new Function
        {
            Name = SnakeCase(method.Name),
            Method = $"{method.ContainingType.ToDisplayString(SymbolDisplayFormat.FullyQualifiedFormat)}.{method.Name}",
        };
        void Error(DiagnosticDescriptor rule, string message) =>
            f.Errors.Add(Diagnostic.Create(rule, location, message));

        foreach (var arg in attribute.NamedArguments)
        {
            switch (arg.Key)
            {
                case "Lane":
                    f.Lane = Convert.ToInt32(arg.Value.Value);
                    break;
                case "MaxArgBytes":
                    f.MaxArg = (int)arg.Value.Value!;
                    break;
                case "MaxReplyBytes":
                    f.MaxReply = (int)arg.Value.Value!;
                    break;
                case "Mutates":
                    f.Mutates = (bool)arg.Value.Value!;
                    break;
                case "Replay":
                    f.Replay = (string?)arg.Value.Value;
                    break;
                case "RatePerSecond":
                    f.Rate = (int)arg.Value.Value!;
                    break;
            }
        }

        if (!IsFunction(method, ResultType))
        {
            Error(Signature, $"{method.Name}: a server function is `static ServerFnResult {method.Name}(ServerCx cx, Value args)`");
        }
        if (!Reachable(method))
        {
            Error(Signature, $"{method.Name}: the method and its containing types must be public or internal and not generic");
        }
        if (!IsWireName(f.Name))
        {
            Error(NameRule, $"{method.Name}: the wire name `{f.Name}` is outside [a-z0-9_]{{1,64}}");
        }
        if (f.Lane < 0 || f.Lane > LaneStream)
        {
            Error(Bounds, $"{method.Name}: unknown lane {f.Lane}");
        }
        if (f.MaxArg < 1 || f.MaxArg > MaxArgBytes)
        {
            Error(Bounds, $"{method.Name}: MaxArgBytes is outside 1 B - 512 KiB");
        }
        if (f.MaxReply < 1 || f.MaxReply > MaxReplyBytes)
        {
            Error(Bounds, $"{method.Name}: MaxReplyBytes is outside 1 B - 64 KiB");
        }
        if (f.Rate < 0 || f.Rate > ushort.MaxValue)
        {
            Error(Bounds, $"{method.Name}: RatePerSecond is outside 0-65535");
        }
        switch (f.Mutates, f.Replay)
        {
            case (true, null):
                Error(ReplayRule, $"{method.Name}: a Mutates function needs Replay, the method that re-authorizes a replayed call");
                break;
            case (false, not null):
                Error(ReplayRule, $"{method.Name}: Replay belongs to Mutates functions");
                break;
            case (true, { } replay):
                var authorize = method.ContainingType.GetMembers(replay).OfType<IMethodSymbol>().ToList();
                if (authorize.Count != 1 || !IsFunction(authorize[0], "bool") || !Reachable(authorize[0]))
                {
                    Error(ReplayRule, $"{method.Name}: Replay `{replay}` must be one `static bool {replay}(ServerCx cx, Value args)` of the same type");
                }
                else
                {
                    f.Replay = $"{method.ContainingType.ToDisplayString(SymbolDisplayFormat.FullyQualifiedFormat)}.{replay}";
                }
                break;
        }
        return f;
    }

    private static bool IsFunction(IMethodSymbol m, string returns) =>
        m.IsStatic
        && !m.IsGenericMethod
        && m.ReturnType.ToDisplayString() == returns
        && m.Parameters.Length == 2
        && m.Parameters.All(p => p.RefKind == RefKind.None)
        && m.Parameters[0].Type.ToDisplayString() == ServerCxType
        && m.Parameters[1].Type.ToDisplayString() == ValueType;

    /// <summary>The generated class calls the method from outside its type.</summary>
    private static bool Reachable(IMethodSymbol m)
    {
        static bool Visible(ISymbol s) =>
            s.DeclaredAccessibility is Accessibility.Public or Accessibility.Internal
                or Accessibility.ProtectedOrInternal;
        if (!Visible(m))
        {
            return false;
        }
        for (var t = m.ContainingType; t != null; t = t.ContainingType)
        {
            if (!Visible(t) || t.IsGenericType)
            {
                return false;
            }
        }
        return true;
    }

    /// <summary>`SetGreeting` → `set_greeting`, `ReadHTTPPage` → `read_http_page`.</summary>
    internal static string SnakeCase(string name)
    {
        var sb = new StringBuilder(name.Length + 8);
        for (int i = 0; i < name.Length; i++)
        {
            char c = name[i];
            if (char.IsUpper(c) && i > 0)
            {
                char prev = name[i - 1];
                bool nextLower = i + 1 < name.Length && char.IsLower(name[i + 1]);
                if (char.IsLower(prev) || char.IsDigit(prev) || (char.IsUpper(prev) && nextLower))
                {
                    sb.Append('_');
                }
            }
            sb.Append(char.ToLowerInvariant(c));
        }
        return sb.ToString();
    }

    private static bool IsWireName(string name) =>
        name.Length is >= 1 and <= 64
        && name.All(c => c is (>= 'a' and <= 'z') or (>= '0' and <= '9') or '_');

    private static void Emit(SourceProductionContext context, ImmutableArray<Function> all)
    {
        bool failed = false;
        foreach (var f in all)
        {
            foreach (var d in f.Errors)
            {
                context.ReportDiagnostic(d);
                failed = true;
            }
        }
        foreach (var group in all.GroupBy(f => f.Name).Where(g => g.Count() > 1))
        {
            context.ReportDiagnostic(Diagnostic.Create(
                NameRule, Location.None, $"two server functions are named `{group.Key}`"));
            failed = true;
        }
        if (all.Length > MaxFunctions)
        {
            context.ReportDiagnostic(Diagnostic.Create(
                Bounds, Location.None, $"more than {MaxFunctions} server functions"));
            failed = true;
        }
        if (failed)
        {
            return;
        }

        var ordered = all.OrderBy(f => f.Name, StringComparer.Ordinal).ToList();
        var descriptor = new List<byte>();
        foreach (var f in ordered)
        {
            descriptor.AddRange(Descriptor(f));
        }
        var hex = string.Concat(descriptor.Select(b => b.ToString("x2")));

        var src = new StringBuilder();
        src.AppendLine(DescriptorMarker + hex);
        src.AppendLine("// <auto-generated/> TentaFlow [ServerFn] exports.");
        src.AppendLine("#nullable enable");
        src.AppendLine("namespace TentaFlow.Generated");
        src.AppendLine("{");
        src.AppendLine("    internal static class TentaflowServerFns");
        src.AppendLine("    {");
        foreach (var f in ordered)
        {
            src.AppendLine($"        [global::System.Runtime.InteropServices.UnmanagedCallersOnly(EntryPoint = \"tf_srv__{f.Name}\")]");
            src.AppendLine($"        private static int Srv_{f.Name}(int argsPtr, int argsLen, int outPtr, int outCap, int outLenPtr) =>");
            src.AppendLine($"            global::TentaFlow.Sdk.ServerFnRuntime.Run(argsPtr, argsLen, outPtr, outCap, outLenPtr, {f.MaxArg}, {f.Method});");
            if (f.Mutates)
            {
                src.AppendLine($"        [global::System.Runtime.InteropServices.UnmanagedCallersOnly(EntryPoint = \"tf_auth__{f.Name}\")]");
                src.AppendLine($"        private static int Auth_{f.Name}(int argsPtr, int argsLen) =>");
                src.AppendLine($"            global::TentaFlow.Sdk.ServerFnRuntime.AuthReplay(argsPtr, argsLen, {f.MaxArg}, {f.Replay});");
            }
        }
        src.AppendLine("    }");
        src.AppendLine("}");
        context.AddSource("TentaflowServerFns.g.cs", src.ToString());
    }

    /// <summary>Canonical CBOR of one descriptor element (keys ascending, shortest heads).</summary>
    internal static byte[] Descriptor(string name, int lane, int maxArg, int maxReply, bool mutates, int rate)
    {
        var o = new List<byte>();
        Head(o, 5, (ulong)(rate > 0 ? 6 : 5));
        Head(o, 0, 0);
        var utf8 = Encoding.UTF8.GetBytes(name);
        Head(o, 3, (ulong)utf8.Length);
        o.AddRange(utf8);
        Head(o, 0, 1);
        Head(o, 0, (ulong)lane);
        Head(o, 0, 2);
        Head(o, 0, (ulong)maxArg);
        Head(o, 0, 3);
        Head(o, 0, (ulong)maxReply);
        Head(o, 0, 4);
        o.Add(mutates ? (byte)0xf5 : (byte)0xf4);
        if (rate > 0)
        {
            Head(o, 0, 5);
            Head(o, 0, (ulong)rate);
        }
        return o.ToArray();
    }

    private static byte[] Descriptor(Function f) =>
        Descriptor(f.Name, f.Lane, f.MaxArg, f.MaxReply, f.Mutates, f.Rate);

    private static void Head(List<byte> o, int major, ulong value)
    {
        byte m = (byte)(major << 5);
        if (value < 24)
        {
            o.Add((byte)(m | (byte)value));
        }
        else if (value <= byte.MaxValue)
        {
            o.Add((byte)(m | 24));
            o.Add((byte)value);
        }
        else if (value <= ushort.MaxValue)
        {
            o.Add((byte)(m | 25));
            o.Add((byte)(value >> 8));
            o.Add((byte)value);
        }
        else
        {
            o.Add((byte)(m | 26));
            for (int shift = 24; shift >= 0; shift -= 8)
            {
                o.Add((byte)(value >> shift));
            }
        }
    }
}
