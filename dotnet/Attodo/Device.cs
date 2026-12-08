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

    /// <summary>
    /// Stops syncing a space and forgets its records, once the user has left
    /// it, say.
    /// </summary>
    /// <exception cref="EditFailureException"><c>Unsent</c>: it has changes that were never sent, and <paramref name="discardUnsent"/> is false.</exception>
    /// <exception cref="AttodoException"><c>InvalidState</c>: a sync is running.</exception>
    public void RemoveSpace(string space, bool discardUnsent = false) =>
        Call("removeSpace", new JsonObject { ["space"] = space, ["discard"] = discardUnsent });

    /// <summary>The personal space, once it has been added.</summary>
    public string? PersonalSpace => Call("personalSpace")?.GetValue<string>();

    /// <summary>Every space this device syncs.</summary>
    public IReadOnlyList<SpaceInfo> Spaces() => Envelope.Read(Call("spaces"), AttodoJson.Default.IReadOnlyListSpaceInfo);

    /// <summary><c>Personal</c>, a shared list's title (SPEC §3.4), or else its key.</summary>
    public string SpaceTitle(string space) => Call("spaceTitle", new JsonObject { ["space"] = space })!.GetValue<string>();

    /// <summary>How many of the user's records have changes not yet on the hosts.</summary>
    public int Pending => Call("pending")!.GetValue<int>();

    /// <summary>
    /// Adds a shared list to the user's apps (SPEC §3.3), so that each of
    /// them finds it. Add it to the device first.
    /// </summary>
    /// <exception cref="EditFailureException">The engine refused it.</exception>
    public void JoinList(string space, DateTimeOffset? now = null) =>
        Call("joinList", new JsonObject { ["space"] = space, ["nowMicros"] = Micros(now) });

    /// <summary>
    /// Takes a shared list out of the user's apps. Sync it once more, then
    /// <see cref="RemoveSpace"/>. What the user wrote there stays.
    /// </summary>
    /// <exception cref="EditFailureException">The engine refused it.</exception>
    public void LeaveList(string space) => Call("leaveList", new JsonObject { ["space"] = space });

    /// <summary>
    /// Keeps what <paramref name="did"/> wrote to a shared list, by copying it
    /// into the user's own records (SPEC §5.7). Call it, and sync, before
    /// removing them from the group. Returns how many records changed.
    /// </summary>
    public int AdoptNow(string space, string did) => Call("adoptNow", new JsonObject { ["space"] = space, ["did"] = did })!.GetValue<int>();

    /// <summary>
    /// The user's writes to a space that its host refused, the latest for
    /// each record, until <see cref="DismissRejected"/>.
    /// </summary>
    public IReadOnlyList<RejectedWrite> Rejected(string space) =>
        Envelope.Read(Call("rejected", new JsonObject { ["space"] = space }), AttodoJson.Default.IReadOnlyListRejectedWrite);

    /// <summary>Forgets a refused write, or without <paramref name="path"/> all of the space's.</summary>
    public void DismissRejected(string space, RecordPath? path = null) =>
        Call("dismissRejected", new JsonObject { ["space"] = space, ["path"] = path is null ? null : Envelope.Node(path, AttodoJson.Default.RecordPath) });

    /// <summary>
    /// The lists (SPEC §6) on <paramref name="today"/>, the user's local date.
    /// <paramref name="timeZone"/> is the user's (by default this system's),
    /// for to-dos that repeat after they're completed.
    /// </summary>
    public Lists Lists(DateOnly today, TimeZoneInfo? timeZone = null) =>
        Envelope.Read(Call("lists", new JsonObject { ["today"] = Date(today), ["utcOffsetMinutes"] = UtcOffset(timeZone) }), AttodoJson.Default.Lists);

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
    /// An object's registers, and where it is. <c>null</c> if it doesn't
    /// exist, or it or what it's in was deleted. They're what the members
    /// share: for the date a list shows, which the user's plan can change,
    /// see <see cref="Rows"/>.
    /// </summary>
    public ObjectInfo? Object(ObjectRef obj) => On("object", obj) is { } found ? Envelope.Read(found, AttodoJson.Default.ObjectInfo) : null;

    /// <summary>
    /// Every object of one collection (<see cref="ObjectCollection"/>) in a
    /// space, in order: its areas, say, or its tags. Completed, trashed and
    /// archived ones are included.
    /// </summary>
    public IReadOnlyList<ObjectInfo> Objects(string space, string collection) =>
        Envelope.Read(Call("objects", new JsonObject { ["space"] = space, ["collection"] = collection }), AttodoJson.Default.IReadOnlyListObjectInfo);

    /// <summary>A to-do's checklist, in order.</summary>
    public IReadOnlyList<ObjectInfo> Checklist(ObjectRef obj) => Envelope.Read(On("checklist", obj), AttodoJson.Default.IReadOnlyListObjectInfo);

    /// <summary>
    /// The user's own plan for an object or a space (SPEC §4.9), which nobody
    /// else sees. Empty if there's none.
    /// </summary>
    public JsonObject Plan(PlanSubject subject) => Call("plan", new JsonObject { ["subject"] = Subject(subject) })!.DeepClone().AsObject();

    /// <summary>
    /// Where an object that was moved to another space is now, for a link to
    /// it. <c>null</c> if it wasn't moved, or was deleted since.
    /// </summary>
    public ObjectRef? MovedTo(ObjectRef obj) => On("movedTo", obj) is { } found ? Envelope.Read(found, AttodoJson.Default.ObjectRef) : null;

    /// <summary>
    /// Up to <paramref name="limit"/> (1000 at most) dates after
    /// <paramref name="after"/> on which a repeat template will repeat.
    /// Upcoming has the first. One that repeats after it's completed has none
    /// until its last instance is.
    /// </summary>
    public IReadOnlyList<DateOnly> Occurrences(ObjectRef template, DateOnly after, int limit, TimeZoneInfo? timeZone = null) =>
        Envelope.Read(
            On("occurrences", template, new JsonObject { ["after"] = Date(after), ["limit"] = limit, ["utcOffsetMinutes"] = UtcOffset(timeZone) }),
            AttodoJson.Default.IReadOnlyListDateOnly);

    /// <summary>
    /// A <c>placement.position</c> between two others (SPEC §4.2), for an
    /// order <see cref="Reorder"/> doesn't keep, such as shared lists in a
    /// sidebar. Without <paramref name="before"/> it's for the start, without
    /// <paramref name="after"/> for the end.
    /// </summary>
    /// <exception cref="EditFailureException"><c>InvalidValue</c>: they aren't in order.</exception>
    public string PositionBetween(string? before, string? after) =>
        Call("positionBetween", new JsonObject { ["before"] = before, ["after"] = after })!.GetValue<string>();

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

    /// <summary>
    /// Creates an object of any collection (<see cref="ObjectCollection"/>):
    /// an area, a project, or a to-do with more than a title.
    /// <paramref name="id"/> is for importers and others who need to choose
    /// it (SPEC §4.1); without one it's fresh, from this device's clock.
    /// Creating an object that exists sets these fields on it.
    /// </summary>
    /// <exception cref="EditFailureException">The engine refused it.</exception>
    public ObjectRef Create(string space, string collection, JsonObject fields, string? id = null, DateTimeOffset? now = null)
    {
        ArgumentNullException.ThrowIfNull(fields);
        var args = new JsonObject
        {
            ["space"] = space,
            ["collection"] = collection,
            ["fields"] = fields.DeepClone(),
            ["id"] = id,
            ["nowMicros"] = Micros(now),
        };
        return Envelope.Read(Call("create", args), AttodoJson.Default.ObjectRef);
    }

    /// <summary>
    /// Sets one register of an object, replacing its whole value; <c>null</c>
    /// clears it. <paramref name="register"/> is one the object's lexicon
    /// declares (<c>deadline</c>, <c>placement</c>), or <c>ext:</c> and an
    /// extension's NSID. In a shared list every member sees the change: for
    /// the user's own layer, use <see cref="SetPlan"/>.
    /// </summary>
    /// <exception cref="EditFailureException">The engine refused it.</exception>
    public void Set(ObjectRef obj, string register, JsonNode? value, DateTimeOffset? now = null) =>
        Edit("set", obj, now, new JsonObject { ["register"] = register, ["value"] = value?.DeepClone() });

    /// <summary>
    /// Sets one register of the user's plan for an object or a space (SPEC
    /// §4.9), as <see cref="Set"/> does. Nobody else sees plans.
    /// <c>schedule</c> is only for shared to-dos: one in the personal space
    /// has its own.
    /// </summary>
    /// <exception cref="EditFailureException">The engine refused it.</exception>
    public void SetPlan(PlanSubject subject, string register, JsonNode? value, DateTimeOffset? now = null) =>
        Call("setPlan", new JsonObject { ["subject"] = Subject(subject), ["register"] = register, ["value"] = value?.DeepClone(), ["nowMicros"] = Micros(now) });

    /// <summary>Removes the user's plan for an object or a space.</summary>
    /// <exception cref="EditFailureException">The engine refused it.</exception>
    public void ClearPlan(PlanSubject subject, DateTimeOffset? now = null) =>
        Call("clearPlan", new JsonObject { ["subject"] = Subject(subject), ["nowMicros"] = Micros(now) });

    /// <summary>Renames any object.</summary>
    /// <exception cref="EditFailureException">The engine refused it.</exception>
    public void SetTitle(ObjectRef obj, string title, DateTimeOffset? now = null) =>
        Edit("setTitle", obj, now, new JsonObject { ["title"] = title });

    /// <summary>Sets the notes; empty notes clear them.</summary>
    /// <exception cref="EditFailureException">The engine refused it.</exception>
    public void SetNotes(ObjectRef obj, string notes, DateTimeOffset? now = null) =>
        Edit("setNotes", obj, now, new JsonObject { ["notes"] = notes });

    /// <summary>Completes an open to-do, or reopens a closed one, as <see cref="SetState"/> does.</summary>
    /// <exception cref="EditFailureException">The engine refused it.</exception>
    public void ToggleDone(ObjectRef obj, DateTimeOffset? now = null) => Edit("toggleDone", obj, now);

    /// <summary>
    /// Opens, completes or cancels a to-do, a project or a checklist item.
    /// Completing or canceling a project does the same to its open to-dos;
    /// reopening it leaves them as they are.
    /// </summary>
    /// <exception cref="EditFailureException">The engine refused it.</exception>
    public void SetState(ObjectRef obj, TodoState state, DateTimeOffset? now = null)
    {
        var name = state switch
        {
            TodoState.Open => "open",
            TodoState.Completed => "completed",
            TodoState.Canceled => "canceled",
            _ => throw new ArgumentOutOfRangeException(nameof(state)),
        };
        Edit("setState", obj, now, new JsonObject { ["state"] = name });
    }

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
    /// Puts siblings in the order given: the to-dos of a project, say, or a
    /// space's areas. Pass all of them; they're in one space.
    /// </summary>
    /// <exception cref="EditFailureException">The engine refused it.</exception>
    public void Reorder(IEnumerable<ObjectRef> objects, DateTimeOffset? now = null) =>
        Call("reorder", new JsonObject { ["objects"] = All(objects), ["nowMicros"] = Micros(now) });

    /// <summary>
    /// Puts the user's Today in the order given, which the others don't see.
    /// Pass the whole list.
    /// </summary>
    /// <exception cref="EditFailureException">The engine refused it.</exception>
    public void ReorderToday(IEnumerable<ObjectRef> objects, DateOnly today, DateTimeOffset? now = null) =>
        Call("reorderToday", new JsonObject { ["objects"] = All(objects), ["today"] = Date(today), ["nowMicros"] = Micros(now) });

    /// <summary>
    /// Moves an area, a project or a to-do to another space, with everything
    /// in it, and returns the copy (SPEC §5.6). <paramref name="placement"/>
    /// says where it goes there; without one it's loose. Tags of the personal
    /// space stay private: they go on the user's plan. This device shows the
    /// move at once; the others see the original until every copy has been
    /// sent.
    /// </summary>
    /// <exception cref="EditFailureException">The engine refused it.</exception>
    public ObjectRef MoveToSpace(ObjectRef obj, string space, JsonObject? placement = null, DateTimeOffset? now = null) =>
        Envelope.Read(
            On("moveToSpace", obj, new JsonObject { ["space"] = space, ["placement"] = placement?.DeepClone(), ["nowMicros"] = Micros(now) }),
            AttodoJson.Default.ObjectRef);

    /// <summary>
    /// Creates the instance of every repeating to-do and project that has
    /// come due by <paramref name="today"/> (SPEC §7), and returns the new
    /// ones. Call it after a sync, when the app opens, and when the day
    /// changes.
    /// </summary>
    public IReadOnlyList<ObjectRef> MaterializeRepeats(DateOnly today, DateTimeOffset? now = null, TimeZoneInfo? timeZone = null) =>
        Envelope.Read(
            Call("materializeRepeats", new JsonObject { ["today"] = Date(today), ["nowMicros"] = Micros(now), ["utcOffsetMinutes"] = UtcOffset(timeZone) }),
            AttodoJson.Default.IReadOnlyListObjectRef);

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

    private JsonNode? On(string method, ObjectRef obj, JsonObject? args = null)
    {
        ArgumentNullException.ThrowIfNull(obj);
        args ??= [];
        args["object"] = Envelope.Node(obj, AttodoJson.Default.ObjectRef);
        return Call(method, args);
    }

    private void Edit(string method, ObjectRef obj, DateTimeOffset? now, JsonObject? args = null)
    {
        args ??= [];
        args["nowMicros"] = Micros(now);
        On(method, obj, args);
    }

    private static JsonNode Subject(PlanSubject subject)
    {
        ArgumentNullException.ThrowIfNull(subject);
        return Envelope.Node(subject, AttodoJson.Default.PlanSubject);
    }

    private static JsonNode All(IEnumerable<ObjectRef> objects) =>
        Envelope.Node(objects as IReadOnlyList<ObjectRef> ?? objects.ToList(), AttodoJson.Default.IReadOnlyListObjectRef);

    private static int UtcOffset(TimeZoneInfo? timeZone) => (int)(timeZone ?? TimeZoneInfo.Local).GetUtcOffset(DateTimeOffset.UtcNow).TotalMinutes;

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
