using System.Buffers;
using System.Text;
using System.Text.Json;
using System.Text.Json.Nodes;
using System.Text.Json.Serialization;
using System.Text.Json.Serialization.Metadata;

namespace Attodo;

/// <summary>
/// The JSON that crosses into the C library, source-generated so it works
/// trimmed and ahead-of-time compiled. Absent and <c>null</c> mean the same
/// to the engine, so nulls aren't written.
/// </summary>
[JsonSourceGenerationOptions(
    PropertyNamingPolicy = JsonKnownNamingPolicy.CamelCase,
    DefaultIgnoreCondition = JsonIgnoreCondition.WhenWritingNull)]
[JsonSerializable(typeof(ObjectRef))]
[JsonSerializable(typeof(IReadOnlyList<ObjectRef>))]
[JsonSerializable(typeof(ObjectInfo))]
[JsonSerializable(typeof(IReadOnlyList<ObjectInfo>))]
[JsonSerializable(typeof(PlanSubject))]
[JsonSerializable(typeof(IReadOnlyList<RejectedWrite>))]
[JsonSerializable(typeof(IReadOnlyList<DateOnly>))]
[JsonSerializable(typeof(IReadOnlyList<Listed>))]
[JsonSerializable(typeof(Lists))]
[JsonSerializable(typeof(IReadOnlyList<Row>))]
[JsonSerializable(typeof(IReadOnlyList<SpaceInfo>))]
[JsonSerializable(typeof(SyncReport))]
[JsonSerializable(typeof(TransportError))]
[JsonSerializable(typeof(RecordPath))]
[JsonSerializable(typeof(WritersPage))]
[JsonSerializable(typeof(OpsPage))]
[JsonSerializable(typeof(RecordValue))]
[JsonSerializable(typeof(Snapshot))]
[JsonSerializable(typeof(IReadOnlyList<Write>))]
[JsonSerializable(typeof(WriteOk))]
internal sealed partial class AttodoJson : JsonSerializerContext
{
    /// <summary><c>getRecord</c>'s answer, which may be none.</summary>
    internal static JsonTypeInfo<RecordValue?> MaybeRecord => Default.RecordValue!;
}

/// <summary>Reading envelopes and writing answers.</summary>
internal static class Envelope
{
    /// <summary>
    /// The value of <c>{"ok":true,"value":…}</c> (<c>null</c> for none), or
    /// the failure of <c>{"ok":false,"error":…}</c>, thrown.
    /// </summary>
    internal static JsonNode? Open(IntPtr returned)
    {
        var o = JsonNode.Parse(Native.Take(returned))!.AsObject();
        if (o["ok"]!.GetValue<bool>())
        {
            return o["value"];
        }
        var e = o["error"]!;
        throw AttodoException.Of(e["name"]!.GetValue<string>(), e["code"]!.GetValue<string>(), e["message"]!.GetValue<string>());
    }

    internal static T Read<T>(JsonNode? value, JsonTypeInfo<T> info) =>
        value is null ? throw new AttodoException("Panic", "Panic", "the attodo library returned no value") : value.Deserialize(info)!;

    internal static JsonNode Node<T>(T value, JsonTypeInfo<T> info) => JsonSerializer.SerializeToNode(value, info)!;

    /// <summary>A transport's answer as the engine reads it: <c>{"ok":true,"value":…}</c> or <c>{"ok":false,"error":…}</c>.</summary>
    internal static string Answer<T>(TransportResult<T> result, JsonTypeInfo<T> info)
    {
        var buffer = new ArrayBufferWriter<byte>();
        using (var w = new Utf8JsonWriter(buffer))
        {
            w.WriteStartObject();
            w.WriteBoolean("ok", result.IsOk);
            if (!result.IsOk)
            {
                w.WritePropertyName("error");
                JsonSerializer.Serialize(w, result.Error!, AttodoJson.Default.TransportError);
            }
            else if (result.Value is not null)
            {
                w.WritePropertyName("value");
                JsonSerializer.Serialize(w, result.Value, info);
            }
            w.WriteEndObject();
        }
        return Encoding.UTF8.GetString(buffer.WrittenSpan);
    }

    internal static string Failed(TransportError error) => Answer(TransportResult<WriteOk>.Fail(error), AttodoJson.Default.WriteOk);

    /// <summary>An answer, read back: what a transport answered, or the simulated network.</summary>
    internal static TransportResult<T> ReadAnswer<T>(string answer, JsonTypeInfo<T> info)
    {
        var o = JsonNode.Parse(answer)!.AsObject();
        if (o["ok"]!.GetValue<bool>())
        {
            var value = o["value"];
            return TransportResult<T>.Ok(value is null ? default! : value.Deserialize(info)!);
        }
        return TransportResult<T>.Fail(o["error"]!.Deserialize(AttodoJson.Default.TransportError)!);
    }
}

/// <summary>
/// A sync's request, sent through an <see cref="ITransport"/>: the request
/// is <c>{"method", "space", …}</c>, and the answer goes back as JSON text.
/// </summary>
internal static class Requests
{
    internal static async Task<string> Send(ITransport t, JsonObject request, CancellationToken ct)
    {
        string Str(string k) => request[k]?.GetValue<string>() ?? throw new JsonException($"the request has no {k}");
        string? Opt(string k) => request[k]?.GetValue<string>();
        var space = Str("space");
        var json = AttodoJson.Default;
        try
        {
            switch (Str("method"))
            {
                case "listWriters":
                    return Envelope.Answer(await t.ListWritersAsync(space, Opt("since"), Opt("cursor"), ct).ConfigureAwait(false), json.WritersPage);
                case "listRepoOps":
                    return Envelope.Answer(await t.ListRepoOpsAsync(space, Str("repo"), Str("since"), Opt("cursor"), ct).ConfigureAwait(false), json.OpsPage);
                case "getRecord":
                    var path = request["path"]!.Deserialize(json.RecordPath)!;
                    return Envelope.Answer(await t.GetRecordAsync(space, Str("repo"), path, ct).ConfigureAwait(false), AttodoJson.MaybeRecord);
                case "getSnapshot":
                    return Envelope.Answer(await t.GetSnapshotAsync(space, Str("repo"), ct).ConfigureAwait(false), json.Snapshot);
                case "applyWrites":
                    var writes = request["writes"]!.Deserialize(json.IReadOnlyListWrite)!;
                    return Envelope.Answer(await t.ApplyWritesAsync(space, writes, ct).ConfigureAwait(false), json.WriteOk);
                case var m:
                    return Envelope.Failed(new TransportError.Xrpc(400, "InvalidRequest", $"no such request: {m}"));
            }
        }
        catch (OperationCanceledException) when (ct.IsCancellationRequested)
        {
            throw;
        }
        catch (Exception e)
        {
            // As in the npm package: a transport that throws is a network
            // error. The request may or may not have been applied.
            return Envelope.Failed(new TransportError.Network(e.Message));
        }
    }
}
