// ===== File: N3FeatureTests.cs - semantics of the N3 SDK surface (continuity, item limits, paths) =====
// The continuity cases are the ones of the spec's collection.rs tests, so the
// C# rule cannot drift from CollectionDelta::continuity. Wire bytes of the
// same features are checked against Rust in GoldenWireTests.

#nullable enable

using System.Collections.Generic;
using TentaFlow.Sdk.Components;
using Xunit;

namespace TentaFlow.Sdk.Tests;

public class N3FeatureTests
{
    private static CollectionDelta Window(ulong baseSeq, ulong seq, bool reset = false, bool finalChunk = true) => new()
    {
        AddonId = "a",
        PanelId = "p",
        CollectionId = "rows",
        BaseSeq = baseSeq,
        Seq = seq,
        Reset = reset,
        FinalChunk = finalChunk,
    };

    private static DeltaCursor At(ulong seq) => DeltaCursor.At(seq);

    [Fact]
    public void ContinuityFollowsTheCursor()
    {
        var d = Window(4, 5);
        Assert.Equal(DeltaContinuity.Apply, d.Continuity(At(4)));
        Assert.Equal(DeltaContinuity.Gap, d.Continuity(At(3)));
        Assert.Equal(DeltaContinuity.AlreadyHeld, d.Continuity(At(5)));
        Assert.Equal(DeltaContinuity.AlreadyHeld, d.Continuity(At(9)));
        Assert.Equal(DeltaContinuity.Gap, d.Continuity(DeltaCursor.FromReport(3)));
        Assert.Equal(DeltaContinuity.AlreadyHeld, d.Continuity(DeltaCursor.FromReport(5)));
        var reset = Window(4, 5, reset: true);
        Assert.Equal(DeltaContinuity.Apply, reset.Continuity(At(0)));
        Assert.Equal(DeltaContinuity.Apply, reset.Continuity(At(4)));
        Assert.Equal(DeltaContinuity.AlreadyHeld, reset.Continuity(At(5)));
        Assert.Equal(DeltaContinuity.AlreadyHeld, reset.Continuity(At(99)));
        Assert.Equal(DeltaContinuity.Apply, reset.Continuity(DeltaCursor.FromReport(99)));
        var foreign = DeltaCursor.At(99, 1);
        d.Origin = 2;
        reset.Origin = 2;
        Assert.Equal(DeltaContinuity.Gap, d.Continuity(foreign));
        Assert.Equal(DeltaContinuity.Apply, reset.Continuity(foreign));
        Assert.Equal(DeltaCursor.At(5, 2), reset.CursorAfter(foreign));
    }

    [Fact]
    public void OverlappingWindowsApplyWhenTheyReachTheCursor()
    {
        var cursor = At(5);
        var cases = new (CollectionDelta Delta, DeltaContinuity Expected)[]
        {
            (Window(5, 7), DeltaContinuity.Apply),
            (Window(5, 6), DeltaContinuity.AlreadyHeld),
            (Window(5, 8), DeltaContinuity.Apply),
            (Window(6, 8), DeltaContinuity.AlreadyHeld),
            (Window(9, 10), DeltaContinuity.Gap),
            (Window(2, 10), DeltaContinuity.Apply),
        };
        foreach (var (delta, expected) in cases)
        {
            Assert.Equal(expected, delta.Continuity(cursor));
            if (expected == DeltaContinuity.Apply)
            {
                cursor = delta.CursorAfter(cursor);
            }
        }
        Assert.Equal(At(10), cursor);
    }

    private static DeltaCursor? Run(DeltaCursor? cursor, (CollectionDelta Delta, DeltaContinuity Expected)[] steps)
    {
        foreach (var (delta, expected) in steps)
        {
            var got = cursor is { } c ? delta.Continuity(c) : DeltaContinuity.Apply;
            Assert.Equal(expected, got);
            if (got == DeltaContinuity.Apply)
            {
                cursor = delta.CursorAfter(cursor);
            }
        }
        return cursor;
    }

    // Same cases as the spec's a_chunked_reset_is_not_continued_by_another_window.
    [Fact]
    public void ChunkedResetIsNotContinuedByAnotherWindow()
    {
        var end = Run(At(300), new[]
        {
            (Window(348, 349, reset: true, finalChunk: false), DeltaContinuity.Apply),
            (Window(349, 350, finalChunk: false), DeltaContinuity.Apply),
            (Window(320, 352), DeltaContinuity.Gap),
            (Window(350, 351, finalChunk: false), DeltaContinuity.Apply),
            (Window(351, 352), DeltaContinuity.Apply),
        });
        Assert.Equal(At(352), end);
        Assert.Equal(DeltaContinuity.AlreadyHeld, Window(320, 352).Continuity(At(352)));
    }

    // Same cases as the spec's a_reset_in_progress_admits_only_its_next_chunk.
    [Fact]
    public void ResetInProgressAdmitsOnlyItsNextChunk()
    {
        var mid = Window(348, 349, reset: true, finalChunk: false).CursorAfter(At(300));
        Assert.Equal(new DeltaCursor(349, true, false, null), mid);
        Assert.Equal(DeltaContinuity.Apply, Window(349, 350, finalChunk: false).Continuity(mid));
        Assert.Equal(DeltaContinuity.Gap, Window(300, 360).Continuity(mid));
        Assert.Equal(DeltaContinuity.Gap, Window(350, 360).Continuity(mid));
        Assert.Equal(DeltaContinuity.AlreadyHeld, Window(347, 348, reset: true, finalChunk: false).Continuity(mid));
        Assert.Equal(DeltaContinuity.AlreadyHeld, Window(348, 349, reset: true, finalChunk: false).Continuity(mid));
        Assert.Equal(DeltaContinuity.AlreadyHeld, Window(340, 349).Continuity(mid));
        var newer = Window(359, 360, reset: true, finalChunk: false);
        Assert.Equal(DeltaContinuity.Apply, newer.Continuity(mid));
        Assert.True(newer.CursorAfter(mid).Resetting);
        Assert.False(Window(359, 360, reset: true).CursorAfter(mid).Resetting);
        Assert.False(Window(300, 360, finalChunk: false).CursorAfter(At(300)).Resetting);
        Assert.True(Window(1, 2, reset: true, finalChunk: false).CursorAfter(null).Resetting);
    }

    // Same cases as the spec's a_repeated_reset_interleaves_and_a_late_older_reset_is_held.
    [Fact]
    public void RepeatedResetInterleavesAndLateOlderResetIsHeld()
    {
        var end = Run(At(300), new[]
        {
            (Window(348, 349, reset: true, finalChunk: false), DeltaContinuity.Apply),
            (Window(349, 350, finalChunk: false), DeltaContinuity.Apply),
            (Window(348, 349, reset: true, finalChunk: false), DeltaContinuity.AlreadyHeld),
            (Window(349, 350, finalChunk: false), DeltaContinuity.AlreadyHeld),
            (Window(350, 351, finalChunk: false), DeltaContinuity.Apply),
            (Window(350, 351, finalChunk: false), DeltaContinuity.AlreadyHeld),
            (Window(351, 352), DeltaContinuity.Apply),
            (Window(351, 352), DeltaContinuity.AlreadyHeld),
            (Window(339, 340, reset: true), DeltaContinuity.AlreadyHeld),
        });
        Assert.Equal(At(352), end);
    }

    [Fact]
    public void ChunkedUpdateAppliesChunkByChunkFromItsBase()
    {
        var removes = new List<string>();
        for (int i = 0; i < CollectionLimits.DeltaMaxItems + 1; i++)
        {
            removes.Add("r" + i);
        }
        var chunks = CollectionDelta.Chunk("a", "p", 1, "rows", 7, new List<Value>(), removes, reset: false);
        Assert.Equal(2, chunks.Count);
        var cursor = At(7);
        foreach (var chunk in chunks)
        {
            Assert.Equal(DeltaContinuity.Apply, chunk.Continuity(cursor));
            cursor = chunk.CursorAfter(cursor);
        }
        // A replay of the whole update after it was held changes nothing.
        Assert.All(chunks, c => Assert.Equal(DeltaContinuity.AlreadyHeld, c.Continuity(cursor)));
        // A client that missed the first chunk sees a gap at the second.
        Assert.Equal(DeltaContinuity.Gap, chunks[1].Continuity(At(7 - 1)));
    }

    [Fact]
    public void ItemFieldNamesAreCountedInUtf8Bytes()
    {
        Assert.False(CollectionLimits.IsValidItemField(""));
        Assert.True(CollectionLimits.IsValidItemField(new string('a', CollectionLimits.ItemFieldMaxLen)));
        Assert.False(CollectionLimits.IsValidItemField(new string('a', CollectionLimits.ItemFieldMaxLen + 1)));
        // 32 two-byte letters = 64 bytes, 33 = 66 bytes.
        Assert.True(CollectionLimits.IsValidItemField(new string('ż', 32)));
        Assert.False(CollectionLimits.IsValidItemField(new string('ż', 33)));
    }

    [Fact]
    public void DottedPathDropsEmptySegmentsLikeRust()
    {
        var expected = StatePath.Ui("active_tab").ToValue().ToCborBytes();
        Assert.Equal(expected, StatePath.Dotted("__ui.active_tab").ToValue().ToCborBytes());
        Assert.Equal(expected, StatePath.Dotted(".__ui..active_tab.").ToValue().ToCborBytes());
        Assert.Empty(StatePath.Dotted("").Segments);
    }
}
