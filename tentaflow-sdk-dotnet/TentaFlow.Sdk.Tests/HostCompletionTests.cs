// ===== File: HostCompletionTests.cs - the host-only completion marker of UI action params =====
// Core sets `__host_completion = true` on every completion action it runs and
// strips the key from browser params; `Ui.IsHostCompletion` must accept only
// that exact marker.

#nullable enable

using TentaFlow.Sdk.Components;
using Xunit;

namespace TentaFlow.Sdk.Tests;

public class HostCompletionTests
{
    [Fact]
    public void OnlyTheExactHostMarkerMakesACompletion()
    {
        Assert.True(Ui.IsHostCompletion(Value.MapOf(
            ("text", Value.Text("a")),
            (Ui.HostCompletionParam, Value.Bool(true)))));

        Assert.False(Ui.IsHostCompletion(Value.MapOf(("text", Value.Text("a")))));
        Assert.False(Ui.IsHostCompletion(Value.MapOf((Ui.HostCompletionParam, Value.Text("true")))));
        Assert.False(Ui.IsHostCompletion(Value.MapOf((Ui.HostCompletionParam, Value.Bool(false)))));
        Assert.False(Ui.IsHostCompletion(Value.Array(Value.Bool(true))));
    }
}
