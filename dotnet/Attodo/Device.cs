using System.Globalization;
using System.Security.Cryptography;
using System.Text.Json.Nodes;

namespace Attodo;

/// <summary>
/// One device's replica of the user's spaces: the attodo sync engine, the
/// same code every attodo app runs (the Rust crate, through its C library).
/// It merges every member's records, builds the lists (SPEC §6), applies
/// edits at once (offline too) and sends them on the next sync.
/// <para>
/// Thread-safe: calls on one device run one at a time. A sync doesn't hold
/// the device while it waits on the network, so the app can read and edit
/// it during <see cref="SyncAsync(string, ITransport, CancellationToken)"/>;
/// those edits are kept. One sync per device runs at a time.
/// </para>
/// <para>
/// Keep it between runs with <see cref="ToJson"/> and <see cref="Load"/>: it
/// holds the user's unsent changes.
/// </para>
/// </summary>
public sealed class Device : IDisposable
{
    private readonly DeviceHandle handle;

    private Device(DeviceHandle handle) => this.handle = handle;

    /// <summary>
    /// A new device for the account <paramref name="me"/> (a DID).
    /// <paramref name="clockId"/> (0–1023) is this install's TID clock id and
    /// <paramref name="seed"/> seeds its jitter; both default to random,
    /// which is what they should be, once per install. They're saved with
    /// the device.
    /// </summary>
    /// <exception cref="AttodoException"><c>InvalidArgument</c>: <paramref name="clockId"/> is 1024 or more.</exception>
    public static Device Create(string me, ushort? clockId = null, ulong? seed = null)
    {
        ArgumentNullException.ThrowIfNull(me);
        var id = clockId ?? (ushort)RandomNumberGenerator.GetInt32(1024);
        var s = seed ?? BitConverter.ToUInt64(RandomNumberGenerator.GetBytes(8));
        return Open(Native.attodo_device_new(me, id, s, out var h), h);
    }

    /// <summary>A device that <see cref="ToJson"/> saved, read back exactly or not at all.</summary>
    /// <exception cref="AttodoException"><c>InvalidArgument</c>: it isn't a saved device in a format this version reads.</exception>
    public static Device Load(string saved)
    {
        ArgumentNullException.ThrowIfNull(saved);
        return Open(Native.attodo_device_load(saved, out var h), h);
    }

    private static Device Open(IntPtr envelope, DeviceHandle h)
    {
        try
        {
            Envelope.Open(envelope);
        }
        catch
        {
            h.Dispose();
            throw;
        }
        return new Device(h);
    }

    /// <summary>The device's state as JSON text (the npm package's <c>DeviceJson</c>), to store as it is.</summary>
    public string ToJson() => Call("toJson")!.ToJsonString();

    /// <summary>The account's DID.</summary>
    public string Me => Call("me")!.GetValue<string>();

    /// <summary>This install's TID clock id.</summary>
    public int ClockId => Call("clockId")!.GetValue<int>();

    /// <summary>Whether a sync of this device is running.</summary>
    public bool IsSyncing => Call("syncing")!.GetValue<bool>();

    /// <summary>Starts syncing a space; nothing if it's already synced. Spaces are found by the app (SPEC §3.3).</summary>
    public void AddSpace(string space, SpaceKind kind) =>
        Call("addSpace", new JsonObject { ["space"] = space, ["kind"] = SpaceKindConverter.Name(kind) });

    /// <summary>The personal space, once it has been added.</summary>
    public string? PersonalSpace => Call("personalSpace")?.GetValue<string>();

    /// <summary>Every space this device syncs.</summary>
    public IReadOnlyList<SpaceInfo> Spaces() => Envelope.Read(Call("spaces"), AttodoJson.Default.IReadOnlyListSpaceInfo);

    /// <summary><c>Personal</c>, a shared list's title (SPEC §3.4), or else its key.</summary>
    public string SpaceTitle(string space) => Call("spaceTitle", new JsonObject { ["space"] = space })!.GetValue<string>();

    /// <summary>How many of the user's records have changes not yet on the hosts.</summary>
    public int Pending => Call("pending")!.GetValue<int>();

    /// <summary>The lists (SPEC §6) on <paramref name="today"/>, the user's local date.</summary>
    public Lists Lists(DateOnly today) => Envelope.Read(Call("lists", new JsonObject { ["today"] = Date(today) }), AttodoJson.Default.Lists);

    /// <summary>Every active to-do and project of one space, projects first, each in its order: a shared list's own list.</summary>
    public IReadOnlyList<Listed> SpaceList(string space) =>
        Envelope.Read(Call("spaceList", new JsonObject { ["space"] = space }), AttodoJson.Default.IReadOnlyListListed);

    /// <summary>What a list shows for each of <paramref name="listed"/>, read in one pass.</summary>
    public IReadOnlyList<Row> Rows(IEnumerable<Listed> listed, DateOnly today)
    {
        var all = listed as IReadOnlyList<Listed> ?? listed.ToList();
        var args = new JsonObject { ["listed"] = Envelope.Node(all, AttodoJson.Default.IReadOnlyListListed), ["today"] = Date(today) };
        return Envelope.Read(Call("rows", args), AttodoJson.Default.IReadOnlyListRow);
    }

    /// <summary>
    /// Adds a to-do with a fresh id. <see cref="When.Inbox"/> only means
    /// something in the personal space; a to-do in a shared list starts
    /// <see cref="When.Anytime"/>.
    /// </summary>
    /// <exception cref="EditFailureException">The engine refused it (<c>UnknownSpace</c>, <c>ReadOnly</c>, <c>TooLarge</c>…).</exception>
    public ObjectRef AddTodo(string space, string title, When when, DateOnly today, DateTimeOffset? now = null)
    {
        var args = new JsonObject
        {
            ["space"] = space,
            ["title"] = title,
            ["when"] = WhenConverter.Name(when),
            ["today"] = Date(today),
            ["nowMicros"] = Micros(now),
        };
        return Envelope.Read(Call("addTodo", args), AttodoJson.Default.ObjectRef);
    }

    /// <summary>Renames a to-do or project.</summary>
    /// <exception cref="EditFailureException">The engine refused it.</exception>
    public void SetTitle(ObjectRef obj, string title, DateTimeOffset? now = null) =>
        Edit("setTitle", obj, now, new JsonObject { ["title"] = title });

    /// <summary>Sets the notes; empty notes clear them.</summary>
    /// <exception cref="EditFailureException">The engine refused it.</exception>
    public void SetNotes(ObjectRef obj, string notes, DateTimeOffset? now = null) =>
        Edit("setNotes", obj, now, new JsonObject { ["notes"] = notes });

    /// <summary>Completes an open to-do, or reopens a closed one.</summary>
    /// <exception cref="EditFailureException">The engine refused it.</exception>
    public void ToggleDone(ObjectRef obj, DateTimeOffset? now = null) => Edit("toggleDone", obj, now);

    /// <summary>
    /// When to do something (SPEC §6.1): its own schedule in the personal
    /// space; in a shared list, the user's private plan for it (SPEC §4.9),
    /// so it changes nothing for the others.
    /// </summary>
    /// <exception cref="EditFailureException">The engine refused it.</exception>
    public void Schedule(ObjectRef obj, When when, DateOnly today, DateTimeOffset? now = null) =>
        Edit("schedule", obj, now, new JsonObject { ["when"] = WhenConverter.Name(when), ["today"] = Date(today) });

    /// <summary>Moves to the Trash, or (<paramref name="trashed"/> false) puts back.</summary>
    /// <exception cref="EditFailureException">The engine refused it.</exception>
    public void Trash(ObjectRef obj, bool trashed = true, DateTimeOffset? now = null) =>
        Edit("trash", obj, now, new JsonObject { ["trashed"] = trashed });

    /// <summary>Deletes for good (SPEC §5.6): every app stops showing it. There is no undo; use the Trash for that.</summary>
    /// <exception cref="EditFailureException">The engine refused it.</exception>
    public void DeleteForever(ObjectRef obj, DateTimeOffset? now = null) => Edit("deleteForever", obj, now);

    /// <summary>
    /// Syncs one space: pulls every writer's changes, then sends the user's.
    /// Each request the engine needs goes through <paramref name="transport"/>.
    /// Problems with a single repo or a refused write are in the report;
    /// edits made meanwhile apply at once and are kept.
    /// </summary>
    /// <exception cref="SyncFailureException">The space couldn't be synced at all (offline, rate limited, access lost).</exception>
    /// <exception cref="AttodoException"><c>InvalidState</c> with code <c>Syncing</c>: a sync of this device is already running.</exception>
    /// <exception cref="OperationCanceledException"><paramref name="cancellationToken"/> was cancelled. Nothing is lost: unsent changes go next time.</exception>
    public Task<SyncReport> SyncAsync(string space, ITransport transport, CancellationToken cancellationToken = default) =>
        SyncAsync(space, transport, DateTimeOffset.UtcNow, cancellationToken);

    /// <summary>As <see cref="SyncAsync(string, ITransport, CancellationToken)"/>, at the time <paramref name="now"/>.</summary>
    public async Task<SyncReport> SyncAsync(string space, ITransport transport, DateTimeOffset now, CancellationToken cancellationToken = default)
    {
        ArgumentNullException.ThrowIfNull(space);
        ArgumentNullException.ThrowIfNull(transport);
        cancellationToken.ThrowIfCancellationRequested();
        var step = Envelope.Open(Native.attodo_sync_start(handle, space, Micros(now)))!;
        var done = false;
        try
        {
            while (step["request"] is JsonObject request)
            {
                var answer = await Requests.Send(transport, request, cancellationToken).ConfigureAwait(false);
                cancellationToken.ThrowIfCancellationRequested();
                step = Envelope.Open(Native.attodo_sync_resume(handle, answer))!;
            }
            done = true;
            return Envelope.Read(step["report"], AttodoJson.Default.SyncReport);
        }
        catch (AttodoException)
        {
            // The engine ended the sync itself.
            done = true;
            throw;
        }
        finally
        {
            if (!done && !handle.IsClosed)
            {
                Native.attodo_sync_cancel(handle);
            }
        }
    }

    /// <summary>Frees the engine. A running sync is abandoned; save first with <see cref="ToJson"/>.</summary>
    public void Dispose() => handle.Dispose();

    private JsonNode? Call(string method, JsonObject? args = null)
    {
        ObjectDisposedException.ThrowIf(handle.IsClosed, this);
        return Envelope.Open(Native.attodo_device_call(handle, method, args?.ToJsonString()));
    }

    private void Edit(string method, ObjectRef obj, DateTimeOffset? now, JsonObject? args = null)
    {
        ArgumentNullException.ThrowIfNull(obj);
        args ??= [];
        args["object"] = Envelope.Node(obj, AttodoJson.Default.ObjectRef);
        args["nowMicros"] = Micros(now);
        Call(method, args);
    }

    internal static string Date(DateOnly d) => d.ToString("yyyy-MM-dd", CultureInfo.InvariantCulture);

    /// <summary>Epoch microseconds.</summary>
    internal static ulong Micros(DateTimeOffset? at)
    {
        var ticks = (at ?? DateTimeOffset.UtcNow).UtcTicks - DateTimeOffset.UnixEpoch.UtcTicks;
        if (ticks < 0)
        {
            throw new ArgumentOutOfRangeException(nameof(at), "before 1970");
        }
        return (ulong)(ticks / 10);
    }
}
