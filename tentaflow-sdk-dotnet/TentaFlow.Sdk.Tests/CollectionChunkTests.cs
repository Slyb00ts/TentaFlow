// ===== File: CollectionChunkTests.cs - CollectionDelta.Chunk splitting rules =====
// A large collection update must arrive as deltas that each fit the 960 KiB
// target and the 4096-item cap, continue one another by seq, and carry
// reset/final_chunk only where the spec allows (§6.9).

#nullable enable

using System;
using System.Collections.Generic;
using TentaFlow.Sdk.Components;
using Xunit;

namespace TentaFlow.Sdk.Tests;

public class CollectionChunkTests
{
    private static Value Item(int i, int bodyBytes) => Value.MapOf(
        ("id", Value.Text($"n{i}")),
        ("body", Value.Text(new string('x', bodyBytes))));

    private static List<Value> Items(int count, int bodyBytes)
    {
        var items = new List<Value>(count);
        for (int i = 0; i < count; i++)
        {
            items.Add(Item(i, bodyBytes));
        }
        return items;
    }

    private static void AssertChain(List<CollectionDelta> chunks, ulong baseSeq, bool reset)
    {
        for (int i = 0; i < chunks.Count; i++)
        {
            var c = chunks[i];
            Assert.Equal(baseSeq + (ulong)i, c.BaseSeq);
            Assert.Equal(baseSeq + (ulong)i + 1, c.Seq);
            Assert.Equal(reset && i == 0, c.Reset);
            Assert.Equal(i == chunks.Count - 1, c.FinalChunk);
            Assert.True(c.Upserts.Count + c.Removes.Count <= CollectionLimits.DeltaMaxItems);
            Assert.True(UiPayloadEncoder.Encode(c).Length <= CollectionLimits.ChunkTargetBytes);
        }
    }

    [Fact]
    public void ItemCapSplitsManySmallItems()
    {
        var items = Items(10_000, 8);
        var chunks = CollectionDelta.Chunk("a", "p", 1, "rows", 100, items, new List<string>(), reset: true);
        Assert.Equal(3, chunks.Count);
        Assert.Equal(new[] { 4096, 4096, 1808 }, chunks.ConvertAll(c => c.Upserts.Count));
        AssertChain(chunks, 100, reset: true);
        // Order is preserved across chunks.
        Assert.Same(items[4096], chunks[1].Upserts[0]);
        Assert.Same(items[9999], chunks[2].Upserts[^1]);
    }

    [Fact]
    public void ByteTargetSplitsLargeItems()
    {
        // ~2 KiB per item: 1500 items are ~3 MiB, under the item cap.
        var items = Items(1500, 2048);
        var chunks = CollectionDelta.Chunk("a", "p", 1, "rows", 0, items, new List<string>(), reset: false);
        Assert.True(chunks.Count >= 4);
        AssertChain(chunks, 0, reset: false);
        var total = 0;
        foreach (var c in chunks)
        {
            total += c.Upserts.Count;
            // Greedy fill: every chunk but the last is close to the target.
            if (!c.FinalChunk)
            {
                Assert.True(UiPayloadEncoder.Encode(c).Length > CollectionLimits.ChunkTargetBytes - 4096);
            }
        }
        Assert.Equal(1500, total);
    }

    [Fact]
    public void RemovesGoFirstThenUpserts()
    {
        var removes = new List<string>();
        for (int i = 0; i < 4000; i++)
        {
            removes.Add($"old{i}");
        }
        var chunks = CollectionDelta.Chunk("a", "p", 1, "rows", 7, Items(200, 4), removes, reset: false);
        Assert.Equal(2, chunks.Count);
        Assert.Equal(4000, chunks[0].Removes.Count);
        Assert.Equal(96, chunks[0].Upserts.Count);
        Assert.Empty(chunks[1].Removes);
        Assert.Equal(104, chunks[1].Upserts.Count);
        AssertChain(chunks, 7, reset: false);
    }

    [Fact]
    public void EmptyResetStillProducesOneDelta()
    {
        var chunks = CollectionDelta.Chunk("a", "p", 1, "rows", 3, new List<Value>(), new List<string>(), reset: true);
        var only = Assert.Single(chunks);
        Assert.True(only.Reset);
        Assert.True(only.FinalChunk);
        Assert.Equal(3ul, only.BaseSeq);
        Assert.Equal(4ul, only.Seq);
    }

    [Fact]
    public void InvalidUpdatesAreRejected()
    {
        var none = new List<string>();
        Assert.Throws<ArgumentException>(() =>
            CollectionDelta.Chunk("a", "p", 1, "Rows", 0, Items(1, 1), none, false));
        Assert.Throws<ArgumentException>(() =>
            CollectionDelta.Chunk("a", "p", 1, "rows", 0, Items(1, 1), new List<string> { "x" }, true));
        Assert.Throws<ArgumentException>(() =>
            CollectionDelta.Chunk("a", "p", 1, "rows", 0, new List<Value> { Value.Text("x") }, none, false));
        Assert.Throws<ArgumentException>(() =>
            CollectionDelta.Chunk("a", "p", 1, "rows", 0,
                new List<Value> { Value.MapOf(("id", Value.UInt(1))) }, none, false));
        Assert.Throws<ArgumentException>(() =>
            CollectionDelta.Chunk("a", "p", 1, "rows", 0, Items(1, 1), new List<string> { "n0" }, false));
        Assert.Throws<ArgumentException>(() =>
            CollectionDelta.Chunk("a", "p", 1, "rows", 0,
                new List<Value> { Value.MapOf(("id", Value.Text(new string('i', 129)))) }, none, false));
        Assert.Throws<ArgumentException>(() =>
            CollectionDelta.Chunk("a", "p", 1, "rows", 0, Items(1, CollectionLimits.ChunkTargetBytes), none, false));
        Assert.Throws<ArgumentException>(() =>
            CollectionDelta.Chunk("a", "p", 1, "rows", ulong.MaxValue, Items(1, 1), none, false));
    }
}
