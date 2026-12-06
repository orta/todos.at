using System.Text.Json;
using System.Text.Json.Nodes;
using System.Text.Json.Serialization;

namespace Attodo;

/// <summary>
/// The hosts, as the engine calls them (SPEC §8.2). An app implements this
/// over its atproto client: it routes each call to the right host (the
/// user's PDS, the space host, each writer's PDS) and handles OAuth, space
/// credentials, request signatures and response MACs. The engine verifies
/// the rest itself: op logs and snapshots against each repo's commit, and
/// CIDs against values.
/// <para>
/// Answer with a <see cref="TransportResult{T}"/>: a value, or a
/// <see cref="TransportError"/>. A method that throws counts as a
/// <see cref="TransportError.Network"/> error, except for an
/// <see cref="OperationCanceledException"/> for the sync's own token, which
/// cancels the sync.
/// </para>
/// <para>
/// Calls come one at a time, from the task running <see cref="Device.SyncAsync(string, ITransport, CancellationToken)"/>.
/// TIDs, CIDs and DIDs are strings; record values are in the data model's
/// JSON form (<c>$link</c>, <c>$bytes</c>), as XRPC returns them.
/// </para>
/// </summary>
public interface ITransport
{
    /// <summary><c>com.atproto.space.listWriters</c> at the space host. <paramref name="since"/> is a space revision.</summary>
    Task<TransportResult<WritersPage>> ListWritersAsync(string space, string? since, string? cursor, CancellationToken cancellationToken);

    /// <summary><c>com.atproto.space.listRepoOps</c> at the writer's PDS, its commit's MAC already checked.</summary>
    Task<TransportResult<OpsPage>> ListRepoOpsAsync(string space, string repo, string since, string? cursor, CancellationToken cancellationToken);

    /// <summary><c>com.atproto.space.getRecord</c>: <c>null</c> for <c>RecordNotFound</c>.</summary>
    Task<TransportResult<RecordValue?>> GetRecordAsync(string space, string repo, RecordPath path, CancellationToken cancellationToken);

    /// <summary>A full copy of a repo (<c>getRepo</c>, or <c>listRecords</c> with <c>getLatestCommit</c>).</summary>
    Task<TransportResult<Snapshot>> GetSnapshotAsync(string space, string repo, CancellationToken cancellationToken);

    /// <summary><c>com.atproto.space.applyWrites</c> to the user's own repo, as one atomic batch.</summary>
    Task<TransportResult<WriteOk>> ApplyWritesAsync(string space, IReadOnlyList<Write> writes, CancellationToken cancellationToken);
}

/// <summary>
/// A transport's answer: a value, or why there is none. Values and errors
/// convert implicitly, so a transport can <c>return page;</c> or
/// <c>return new TransportError.Network("offline");</c>.
/// </summary>
public sealed class TransportResult<T>
{
    private TransportResult(bool ok, T? value, TransportError? error)
    {
        IsOk = ok;
        Value = value;
        Error = error;
    }

    /// <summary>Whether the host answered with a value.</summary>
    public bool IsOk { get; }

    /// <summary>The value, when <see cref="IsOk"/>.</summary>
    public T? Value { get; }

    /// <summary>The error, when not <see cref="IsOk"/>.</summary>
    public TransportError? Error { get; }

    /// <summary>An answer with a value.</summary>
    public static TransportResult<T> Ok(T value) => new(true, value, null);

    /// <summary>An answer with an error.</summary>
    public static TransportResult<T> Fail(TransportError error) => new(false, default, error ?? throw new ArgumentNullException(nameof(error)));

    /// <summary>An answer with a value.</summary>
    public static implicit operator TransportResult<T>(T value) => Ok(value);

    /// <summary>An answer with an error.</summary>
    public static implicit operator TransportResult<T>(TransportError error) => Fail(error);
}

/// <summary>Why a host gave no value.</summary>
[JsonConverter(typeof(TransportErrorConverter))]
public abstract record TransportError
{
    private TransportError() { }

    /// <summary>No response: offline, timed out, connection reset. The request may or may not have been applied.</summary>
    public sealed record Network(string Message) : TransportError;

    /// <summary>A 5xx response, or one that doesn't parse or verify (use 502).</summary>
    public sealed record Server(int Status, string Message) : TransportError;

    /// <summary>A 429: wait at least this long before trying again (SPEC §8.6). Read it from <c>Retry-After</c>.</summary>
    public sealed record RateLimited(long RetryAfterMs) : TransportError;

    /// <summary>Any other XRPC error, by name: <c>RecordNotFound</c>, <c>InvalidRecord</c>, <c>SpaceDeleted</c>, <c>AccountNotAuthorized</c>…</summary>
    public sealed record Xrpc(int Status, string Error, string Message) : TransportError;
}

/// <summary>A record's place in a repo.</summary>
public sealed record RecordPath(string Collection, string Rkey);

/// <summary>An entry of <c>listWriters</c>. <paramref name="RepoRev"/> is <c>null</c> for <c>repoRemoved</c>.</summary>
public sealed record WriterEntry(string Repo, string SpaceRev, string? RepoRev = null);

/// <summary>A page of <c>listWriters</c>.</summary>
public sealed record WritersPage(IReadOnlyList<WriterEntry> Entries, string? Cursor = null);

/// <summary><c>com.atproto.space.defs#commit</c>, its <c>data</c> as <c>{ "$bytes": … }</c>.</summary>
public sealed record Commit(long Ver, string Repo, string Space, string Rev, Bytes Data);

/// <summary>Bytes in the data model's JSON form: <c>{ "$bytes": "&lt;base64&gt;" }</c>.</summary>
public sealed record Bytes([property: JsonPropertyName("$bytes")] string Base64);

/// <summary><c>com.atproto.space.listRepoOps#opEntry</c>. CIDs are strings; <paramref name="Cid"/> is <c>null</c> for a deletion.</summary>
public sealed record OpEntry(string Rev, RecordPath Path, string? Cid = null, string? Prev = null, JsonNode? Value = null);

/// <summary>A page of <c>listRepoOps</c>, with the repo's commit.</summary>
public sealed record OpsPage(IReadOnlyList<OpEntry> Ops, Commit Commit, string? Cursor = null);

/// <summary>A record and its CID.</summary>
public sealed record RecordValue(string Cid, JsonNode Value);

/// <summary>A record of a <see cref="Snapshot"/>.</summary>
public sealed record SnapshotRecord(RecordPath Path, string Cid, JsonNode Value);

/// <summary>Every record of a repo, and the commit they should match.</summary>
public sealed record Snapshot(Commit Commit, IReadOnlyList<SnapshotRecord> Records);

/// <summary>What a write does.</summary>
[JsonConverter(typeof(WriteActionConverter))]
public enum WriteAction
{
    /// <summary><c>com.atproto.space.applyWrites#create</c>.</summary>
    Create,
    /// <summary><c>com.atproto.space.applyWrites#update</c>.</summary>
    Update,
    /// <summary><c>com.atproto.space.applyWrites#delete</c>: no value.</summary>
    Delete,
}

/// <summary>One write of an <c>applyWrites</c> batch.</summary>
public sealed record Write(WriteAction Action, RecordPath Path, JsonNode? Value = null);

/// <summary>The host's <c>RateLimit-*</c> headers; <paramref name="ResetMs"/> is epoch milliseconds.</summary>
public sealed record RateLimit(long Limit, long Remaining, long ResetMs);

/// <summary><c>applyWrites</c> succeeded. Pass the rate-limit headers when the host sends them (SPEC §8.6).</summary>
public sealed record WriteOk(RateLimit? RateLimit = null);

internal sealed class WriteActionConverter : JsonConverter<WriteAction>
{
    public override WriteAction Read(ref Utf8JsonReader reader, Type typeToConvert, JsonSerializerOptions options) => reader.GetString() switch
    {
        "create" => WriteAction.Create,
        "update" => WriteAction.Update,
        "delete" => WriteAction.Delete,
        var s => throw new JsonException($"not a write action: {s}"),
    };

    public override void Write(Utf8JsonWriter writer, WriteAction value, JsonSerializerOptions options) => writer.WriteStringValue(value switch
    {
        WriteAction.Create => "create",
        WriteAction.Update => "update",
        WriteAction.Delete => "delete",
        _ => throw new ArgumentOutOfRangeException(nameof(value)),
    });
}

/// <summary>A <see cref="TransportError"/> as <c>{ "kind": "network" | "server" | "rateLimited" | "xrpc", … }</c>.</summary>
internal sealed class TransportErrorConverter : JsonConverter<TransportError>
{
    public override TransportError Read(ref Utf8JsonReader reader, Type typeToConvert, JsonSerializerOptions options)
    {
        using var doc = JsonDocument.ParseValue(ref reader);
        var e = doc.RootElement;
        string Str(string k) => e.TryGetProperty(k, out var v) && v.ValueKind == JsonValueKind.String ? v.GetString()! : "";
        int Status() => e.GetProperty("status").GetInt32();
        return Str("kind") switch
        {
            "network" => new TransportError.Network(Str("message")),
            "server" => new TransportError.Server(Status(), Str("message")),
            "rateLimited" => new TransportError.RateLimited((long)Math.Ceiling(e.GetProperty("retryAfterMs").GetDouble())),
            "xrpc" => new TransportError.Xrpc(Status(), Str("error"), Str("message")),
            var k => throw new JsonException($"not a transport error kind: {k}"),
        };
    }

    public override void Write(Utf8JsonWriter writer, TransportError value, JsonSerializerOptions options)
    {
        writer.WriteStartObject();
        switch (value)
        {
            case TransportError.Network n:
                writer.WriteString("kind", "network");
                writer.WriteString("message", n.Message);
                break;
            case TransportError.Server s:
                writer.WriteString("kind", "server");
                writer.WriteNumber("status", s.Status);
                writer.WriteString("message", s.Message);
                break;
            case TransportError.RateLimited r:
                writer.WriteString("kind", "rateLimited");
                writer.WriteNumber("retryAfterMs", r.RetryAfterMs);
                break;
            case TransportError.Xrpc x:
                writer.WriteString("kind", "xrpc");
                writer.WriteNumber("status", x.Status);
                writer.WriteString("error", x.Error);
                writer.WriteString("message", x.Message);
                break;
            default:
                throw new ArgumentOutOfRangeException(nameof(value));
        }
        writer.WriteEndObject();
    }
}
