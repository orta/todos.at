using System.Text.Json.Nodes;
using System.Text.Json.Serialization.Metadata;

namespace Attodo;

/// <summary>
/// An in-memory atproto network, as the engine's own tests use: a PDS per
/// account and a space host, behaving as the reference implementations do.
/// For demos and an app's tests. Its clients answer through the same JSON
/// a real <see cref="ITransport"/> does.
/// </summary>
/// <example>
/// <code>
/// using var net = new SimNetwork();
/// net.CreateSpace(personal);
/// await device.SyncAsync(personal, net.Client(me));
/// </code>
/// </example>
public sealed class SimNetwork : IDisposable
{
    private readonly SimHandle handle = new(Native.attodo_sim_new());

    /// <summary>
    /// Creates a space. <paramref name="writers"/> and <paramref name="readers"/>
    /// are the DIDs allowed; <c>null</c> lets anyone, as for a personal space,
    /// which only its owner writes.
    /// </summary>
    public void CreateSpace(string space, IEnumerable<string>? writers = null, IEnumerable<string>? readers = null)
    {
        var args = new JsonObject { ["space"] = space };
        if (writers is not null)
        {
            args["writers"] = new JsonArray(writers.Select(w => (JsonNode)w).ToArray());
        }
        if (readers is not null)
        {
            args["readers"] = new JsonArray(readers.Select(r => (JsonNode)r).ToArray());
        }
        Call("createSpace", args);
    }

    /// <summary>Takes <paramref name="did"/> out of the space's writers.</summary>
    public void RemoveWriter(string space, string did) => Call("removeWriter", new JsonObject { ["space"] = space, ["did"] = did });

    /// <summary>Lets <paramref name="did"/> write to the space again.</summary>
    public void AllowWriter(string space, string did) => Call("allowWriter", new JsonObject { ["space"] = space, ["did"] = did });

    /// <summary>Fails a call <paramref name="did"/> makes with <paramref name="error"/>, unapplied: the next one, or the one after <paramref name="skip"/> more have gone through.</summary>
    public void Fail(string did, TransportError error, int skip = 0) =>
        Call("fail", new JsonObject { ["did"] = did, ["error"] = Envelope.Node(error, AttodoJson.Default.TransportError), ["skip"] = skip });

    /// <summary>Applies the next <c>applyWrites</c> by <paramref name="did"/>, but loses its response.</summary>
    public void LoseResponse(string did) => Call("loseResponse", new JsonObject { ["did"] = did });

    /// <summary>A transport for the account <paramref name="did"/>.</summary>
    public ITransport Client(string did) => new SimTransport(this, did);

    /// <summary>Frees the network.</summary>
    public void Dispose() => handle.Dispose();

    private void Call(string method, JsonObject args)
    {
        ObjectDisposedException.ThrowIf(handle.IsClosed, this);
        Envelope.Open(Native.attodo_sim_call(handle, method, args.ToJsonString()));
    }

    /// <summary>The network's answer to a request, as text.</summary>
    internal string Answer(string did, JsonObject request)
    {
        ObjectDisposedException.ThrowIf(handle.IsClosed, this);
        return Native.Take(Native.attodo_sim_answer(handle, did, request.ToJsonString()));
    }

    private sealed class SimTransport(SimNetwork net, string did) : ITransport
    {
        private Task<TransportResult<T>> Ask<T>(JsonObject request, JsonTypeInfo<T> info) =>
            Task.FromResult(Envelope.ReadAnswer(net.Answer(did, request), info));

        private static JsonObject Request(string method, string space, params (string Key, string? Value)[] args)
        {
            var o = new JsonObject { ["method"] = method, ["space"] = space };
            foreach (var (k, v) in args)
            {
                if (v is not null)
                {
                    o[k] = v;
                }
            }
            return o;
        }

        public Task<TransportResult<WritersPage>> ListWritersAsync(string space, string? since, string? cursor, CancellationToken cancellationToken) =>
            Ask(Request("listWriters", space, ("since", since), ("cursor", cursor)), AttodoJson.Default.WritersPage);

        public Task<TransportResult<OpsPage>> ListRepoOpsAsync(string space, string repo, string since, string? cursor, CancellationToken cancellationToken) =>
            Ask(Request("listRepoOps", space, ("repo", repo), ("since", since), ("cursor", cursor)), AttodoJson.Default.OpsPage);

        public Task<TransportResult<RecordValue?>> GetRecordAsync(string space, string repo, RecordPath path, CancellationToken cancellationToken)
        {
            var r = Request("getRecord", space, ("repo", repo));
            r["path"] = Envelope.Node(path, AttodoJson.Default.RecordPath);
            return Ask(r, AttodoJson.MaybeRecord);
        }

        public Task<TransportResult<Snapshot>> GetSnapshotAsync(string space, string repo, CancellationToken cancellationToken) =>
            Ask(Request("getSnapshot", space, ("repo", repo)), AttodoJson.Default.Snapshot);

        public Task<TransportResult<WriteOk>> ApplyWritesAsync(string space, IReadOnlyList<Write> writes, CancellationToken cancellationToken)
        {
            var r = Request("applyWrites", space);
            r["writes"] = Envelope.Node(writes, AttodoJson.Default.IReadOnlyListWrite);
            return Ask(r, AttodoJson.Default.WriteOk);
        }
    }
}
