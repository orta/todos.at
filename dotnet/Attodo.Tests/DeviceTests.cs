using System.Text.Json.Nodes;
using Attodo;

namespace Attodo.Tests;

/// <summary>
/// The engine from .NET, syncing over its simulated network: two accounts
/// with a personal space each and a shared list, as in
/// rust/attodo-ffi/tests/ffi.rs.
/// </summary>
public sealed class DeviceTests : IDisposable
{
    private const string Alice = "did:plc:alice";
    private const string Bob = "did:plc:bob";
    private const string Shared = "at:space/did:plc:group/at.todos.sharedSpace/kitchen";
    private static readonly DateOnly Today = new(2026, 12, 6);
    private static readonly DateTimeOffset Now = new(2026, 12, 6, 9, 0, 0, TimeSpan.Zero);

    private static string Personal(string did) => $"at:space/{did}/at.todos.personalSpace/self";

    private readonly SimNetwork net = new();
    private readonly List<Device> devices = [];

    public DeviceTests()
    {
        net.CreateSpace(Personal(Alice));
        net.CreateSpace(Personal(Bob));
        net.CreateSpace(Shared, writers: [Alice, Bob], readers: [Alice, Bob]);
    }

    public void Dispose()
    {
        devices.ForEach(d => d.Dispose());
        net.Dispose();
    }

    private Device Joined(string did)
    {
        var d = Device.Create(did);
        d.AddSpace(Personal(did), SpaceKind.Personal);
        d.AddSpace(Shared, SpaceKind.Shared);
        devices.Add(d);
        return d;
    }

    private static string[] Titles(Device d, IReadOnlyList<Listed> listed) => d.Rows(listed, Today).Select(r => r.Title).ToArray();

    [Fact]
    public async Task SharesThroughTheSimulatedNetwork()
    {
        var (alice, bob) = (Joined(Alice), Joined(Bob));
        var milk = alice.AddTodo(Shared, "Oat milk", When.Anytime, Today, Now);
        alice.AddTodo(Personal(Alice), "Call mum", When.Today, Today, Now);
        Assert.Equal(2, alice.Pending);
        Assert.Equal(Personal(Alice), alice.PersonalSpace);

        foreach (var space in new[] { Personal(Alice), Shared })
        {
            var report = await alice.SyncAsync(space, net.Client(Alice), Now);
            Assert.Equal(1, report.Flush.Written);
            Assert.Null(report.Flush.Stopped);
        }
        Assert.Equal(0, alice.Pending);

        await bob.SyncAsync(Shared, net.Client(Bob), Now);
        Assert.Equal(["Oat milk"], Titles(bob, bob.SpaceList(Shared)));
        Assert.Empty(bob.Lists(Today).Today);

        bob.ToggleDone(milk, Now.AddSeconds(1));
        await bob.SyncAsync(Shared, net.Client(Bob), Now.AddSeconds(2));
        await alice.SyncAsync(Shared, net.Client(Alice), Now.AddSeconds(3));
        var lists = alice.Lists(Today);
        Assert.Equal(["Oat milk"], Titles(alice, lists.Logbook));
        Assert.Equal(["Call mum"], Titles(alice, lists.Today));
        var row = alice.Rows(lists.Logbook, Today).Single();
        Assert.Equal("completed", row.State);
        Assert.Equal(milk, row.Object);

        var spaces = alice.Spaces();
        Assert.Contains(spaces, s => s.Kind == SpaceKind.Personal && s.Title == "Personal");
        Assert.Contains(spaces, s => s.Kind == SpaceKind.Shared && s.Space == Shared && !s.ReadOnly);
    }

    /// <summary>The simulated network, holding its first answer until released.</summary>
    private sealed class Held(ITransport inner) : ITransport
    {
        public readonly TaskCompletionSource RequestOut = new(TaskCreationOptions.RunContinuationsAsynchronously);
        public readonly TaskCompletionSource Release = new(TaskCreationOptions.RunContinuationsAsynchronously);

        private async Task Hold()
        {
            RequestOut.TrySetResult();
            await Release.Task;
        }

        public async Task<TransportResult<WritersPage>> ListWritersAsync(string space, string? since, string? cursor, CancellationToken ct)
        {
            await Hold();
            return await inner.ListWritersAsync(space, since, cursor, ct);
        }

        public async Task<TransportResult<OpsPage>> ListRepoOpsAsync(string space, string repo, string since, string? cursor, CancellationToken ct)
        {
            await Hold();
            return await inner.ListRepoOpsAsync(space, repo, since, cursor, ct);
        }

        public async Task<TransportResult<RecordValue?>> GetRecordAsync(string space, string repo, RecordPath path, CancellationToken ct)
        {
            await Hold();
            return await inner.GetRecordAsync(space, repo, path, ct);
        }

        public async Task<TransportResult<Snapshot>> GetSnapshotAsync(string space, string repo, CancellationToken ct)
        {
            await Hold();
            return await inner.GetSnapshotAsync(space, repo, ct);
        }

        public async Task<TransportResult<WriteOk>> ApplyWritesAsync(string space, IReadOnlyList<Write> writes, CancellationToken ct)
        {
            await Hold();
            return await inner.ApplyWritesAsync(space, writes, ct);
        }
    }

    [Fact]
    public async Task EditsMadeWhileARequestIsOutAreKept()
    {
        var (alice, bob) = (Joined(Alice), Joined(Bob));
        var held = new Held(net.Client(Alice));
        var sync = alice.SyncAsync(Shared, held, Now);
        await held.RequestOut.Task;

        // The request is out: the device can still be read and edited.
        Assert.True(alice.IsSyncing);
        alice.AddTodo(Shared, "Bread", When.Anytime, Today, Now);
        Assert.Equal(1, alice.Pending);
        held.Release.SetResult();
        await sync;

        Assert.False(alice.IsSyncing);
        await alice.SyncAsync(Shared, net.Client(Alice), Now.AddSeconds(1));
        Assert.Equal(0, alice.Pending);
        await bob.SyncAsync(Shared, net.Client(Bob), Now.AddSeconds(2));
        Assert.Equal(["Bread"], Titles(bob, bob.SpaceList(Shared)));
    }

    [Fact]
    public async Task OneSyncAtATime()
    {
        var alice = Joined(Alice);
        var held = new Held(net.Client(Alice));
        var first = alice.SyncAsync(Shared, held, Now);
        await held.RequestOut.Task;
        var e = await Assert.ThrowsAsync<AttodoException>(() => alice.SyncAsync(Shared, net.Client(Alice), Now));
        Assert.Equal(("InvalidState", "Syncing"), (e.Name, e.Code));
        held.Release.SetResult();
        await first;
    }

    [Fact]
    public async Task SavesAndLoads()
    {
        var alice = Joined(Alice);
        alice.AddTodo(Personal(Alice), "Unsent", When.Today, Today, Now);
        var saved = alice.ToJson();

        using var again = Device.Load(saved);
        Assert.Equal(saved, again.ToJson());
        Assert.Equal(Alice, again.Me);
        Assert.Equal(alice.ClockId, again.ClockId);
        Assert.Equal(["Unsent"], Titles(again, again.Lists(Today).Today));
        Assert.Equal(1, again.Pending);
        await again.SyncAsync(Personal(Alice), net.Client(Alice), Now);
        Assert.Equal(0, again.Pending);

        var e = Assert.Throws<AttodoException>(() => Device.Load("{\"format\":99}"));
        Assert.Equal("InvalidArgument", e.Name);
    }

    [Fact]
    public void EditFailuresAreNamed()
    {
        var alice = Joined(Alice);
        var e = Assert.Throws<EditFailureException>(() => alice.AddTodo(Personal(Bob), "x", When.Today, Today, Now));
        Assert.Equal("UnknownSpace", e.Code);

        var gone = new ObjectRef(Shared, "at.todos.item", "3mfa2xyzabc22");
        Assert.Equal("NotFound", Assert.Throws<EditFailureException>(() => alice.ToggleDone(gone, Now)).Code);

        var bad = Assert.Throws<AttodoException>(() => alice.SpaceTitle("not a space"));
        Assert.Equal("InvalidArgument", bad.Name);
        Assert.Throws<ArgumentOutOfRangeException>(() => alice.AddTodo(Shared, "x", When.Today, Today, DateTimeOffset.UnixEpoch.AddDays(-1)));
    }

    /// <summary>A transport that can't reach anything.</summary>
    private sealed class Unreachable : ITransport
    {
        public Task<TransportResult<WritersPage>> ListWritersAsync(string space, string? since, string? cursor, CancellationToken ct) =>
            throw new HttpRequestException("no route to host");

        public Task<TransportResult<OpsPage>> ListRepoOpsAsync(string space, string repo, string since, string? cursor, CancellationToken ct) =>
            Task.FromResult<TransportResult<OpsPage>>(new TransportError.Server(503, "unavailable"));

        public Task<TransportResult<RecordValue?>> GetRecordAsync(string space, string repo, RecordPath path, CancellationToken ct) =>
            throw new HttpRequestException("no route to host");

        public Task<TransportResult<Snapshot>> GetSnapshotAsync(string space, string repo, CancellationToken ct) =>
            throw new HttpRequestException("no route to host");

        public Task<TransportResult<WriteOk>> ApplyWritesAsync(string space, IReadOnlyList<Write> writes, CancellationToken ct) =>
            throw new HttpRequestException("no route to host");
    }

    [Fact]
    public async Task SyncFailuresAreNamed()
    {
        var alice = Joined(Alice);
        alice.AddTodo(Shared, "Kept", When.Anytime, Today, Now);

        // A transport that throws is a network error, as in the npm package.
        var e = await Assert.ThrowsAsync<SyncFailureException>(() => alice.SyncAsync(Shared, new Unreachable(), Now));
        Assert.Equal("Transport:Network", e.Code);
        Assert.False(alice.IsSyncing);

        // The simulated network failing the space host's listing.
        net.Fail(Alice, new TransportError.Xrpc(400, "InvalidRequest", "nope"));
        var x = await Assert.ThrowsAsync<SyncFailureException>(() => alice.SyncAsync(Shared, net.Client(Alice), Now));
        Assert.Equal("Transport:InvalidRequest", x.Code);

        // Nothing was lost.
        Assert.Equal(1, alice.Pending);
        var report = await alice.SyncAsync(Shared, net.Client(Alice), Now);
        Assert.Equal(1, report.Flush.Written);
    }

    /// <summary>A transport whose requests never answer.</summary>
    private sealed class Silent(TaskCompletionSource asked) : ITransport
    {
        private async Task<TransportResult<T>> Wait<T>(CancellationToken ct)
        {
            asked.TrySetResult();
            await Task.Delay(Timeout.Infinite, ct);
            throw new InvalidOperationException("unreachable");
        }

        public Task<TransportResult<WritersPage>> ListWritersAsync(string space, string? since, string? cursor, CancellationToken ct) => Wait<WritersPage>(ct);
        public Task<TransportResult<OpsPage>> ListRepoOpsAsync(string space, string repo, string since, string? cursor, CancellationToken ct) => Wait<OpsPage>(ct);
        public Task<TransportResult<RecordValue?>> GetRecordAsync(string space, string repo, RecordPath path, CancellationToken ct) => Wait<RecordValue?>(ct);
        public Task<TransportResult<Snapshot>> GetSnapshotAsync(string space, string repo, CancellationToken ct) => Wait<Snapshot>(ct);
        public Task<TransportResult<WriteOk>> ApplyWritesAsync(string space, IReadOnlyList<Write> writes, CancellationToken ct) => Wait<WriteOk>(ct);
    }

    [Fact]
    public async Task CancellingAbandonsTheSync()
    {
        var alice = Joined(Alice);
        alice.AddTodo(Shared, "Kept", When.Anytime, Today, Now);
        var asked = new TaskCompletionSource(TaskCreationOptions.RunContinuationsAsynchronously);
        using var cts = new CancellationTokenSource();
        var sync = alice.SyncAsync(Shared, new Silent(asked), Now, cts.Token);
        await asked.Task;
        Assert.True(alice.IsSyncing);
        cts.Cancel();
        await Assert.ThrowsAnyAsync<OperationCanceledException>(() => sync);
        Assert.False(alice.IsSyncing);

        Assert.Equal(1, alice.Pending);
        var report = await alice.SyncAsync(Shared, net.Client(Alice), Now);
        Assert.Equal(1, report.Flush.Written);
        Assert.Equal(0, alice.Pending);
    }

    private static string? Title(ObjectInfo o) => o.Fields["title"]?.GetValue<string>();

    [Fact]
    public async Task WorksOnAnyObject()
    {
        var alice = Joined(Alice);
        var home = Personal(Alice);
        var trip = alice.Create(home, ObjectCollection.Project, new JsonObject { ["title"] = "Trip" }, now: Now);
        JsonObject In(string title) => new() { ["title"] = title, ["placement"] = new JsonObject { ["project"] = trip.Id } };
        var pack = alice.Create(home, ObjectCollection.Item, In("Pack"), now: Now);
        var book = alice.Create(home, ObjectCollection.Item, In("Book"), id: "import-1", now: Now);
        alice.Create(home, ObjectCollection.ChecklistItem, new JsonObject { ["title"] = "Socks", ["placement"] = new JsonObject { ["item"] = pack.Id } }, now: Now);
        Assert.Equal("import-1", book.Id);
        Assert.Equal(["Socks"], alice.Checklist(pack).Select(Title));

        alice.Set(pack, "deadline", "2026-12-06", Now);
        alice.Set(pack, "ext:com.example.effort", 3, Now);
        alice.SetPlan(pack, "reminder", new JsonObject { ["time"] = "08:00" }, Now);
        alice.SetPlan(new PlanSubject(Shared), "include", "assigned", Now);
        Assert.Equal("08:00", alice.Plan(pack)["reminder"]!["time"]!.GetValue<string>());
        Assert.Equal("assigned", alice.Plan(new PlanSubject(Shared))["include"]!.GetValue<string>());
        var info = alice.Object(pack)!;
        Assert.Equal((trip.Id, true, false), (info.Place.Project, info.Active, info.Trashed));
        Assert.Equal(3, info.Fields["ext"]!["com.example.effort"]!.GetValue<int>());
        alice.Reorder([book, pack], Now);
        Assert.Equal(["Book", "Pack"], alice.Objects(home, ObjectCollection.Item).Select(Title));
        alice.ReorderToday([pack], Today, Now);

        Row RowOf(ObjectRef o) => alice.Rows([new Listed(o)], Today).Single();
        var row = RowOf(pack);
        Assert.Equal(("08:00", "Trip", false), (row.Reminder, row.Project, row.Repeats));
        Assert.Empty(row.Tags);
        alice.SetState(trip, TodoState.Canceled, Now);
        Assert.Equal("canceled", RowOf(pack).State);
        alice.Set(pack, "deadline", null, Now.AddSeconds(1));
        alice.ClearPlan(pack, Now.AddSeconds(1));
        Assert.Empty(alice.Plan(pack));
        Assert.Null(alice.Object(pack)!.Fields["deadline"]);

        var moved = alice.MoveToSpace(trip, Shared, now: Now.AddSeconds(2));
        Assert.Equal(moved, alice.MovedTo(trip));
        Assert.Null(alice.Object(trip));
        foreach (var space in new[] { Shared, home })
        {
            await alice.SyncAsync(space, net.Client(Alice), Now.AddSeconds(3));
        }
        Assert.Equal(0, alice.Pending);
        Assert.Equal("a0V", alice.PositionBetween("a0", "a1"));
        Assert.Equal("a0", alice.PositionBetween(null, null));
    }

    [Fact]
    public void RepeatsAfterCompletionInTheUsersTimeZone()
    {
        var alice = Joined(Alice);
        var east = TimeZoneInfo.CreateCustomTimeZone("east", TimeSpan.FromHours(13), "east", "east");
        var rule = new JsonObject { ["rule"] = "FREQ=DAILY", ["mode"] = "afterCompletion", ["anchor"] = "2026-12-06" };
        var water = alice.Create(Personal(Alice), ObjectCollection.Item, new JsonObject { ["title"] = "Water", ["repeat"] = rule }, now: Now);
        var made = alice.MaterializeRepeats(Today, Now, east);
        Assert.Equal(["Water"], Titles(alice, alice.Lists(Today, east).Today));
        // Noon UTC is the next day, 13 hours east.
        var noon = Now.AddHours(3);
        alice.ToggleDone(made.Single(), noon);
        Assert.Equal([new DateOnly(2026, 12, 8)], alice.Occurrences(water, Today, 3, east));
        var next = alice.Lists(Today, east).Upcoming;
        Assert.Equal([new Listed(water, new DateOnly(2026, 12, 8))], next);
        Assert.True(alice.Rows(next, Today).Single().Repeats);
        Assert.Equal("Template", Assert.Throws<EditFailureException>(() => alice.ToggleDone(water, noon)).Code);
    }

    [Fact]
    public async Task JoinsLeavesAndRemovesLists()
    {
        var alice = Joined(Alice);
        bool IsJoined() => alice.Spaces().Single(s => s.Space == Shared).Joined;
        Assert.False(IsJoined());
        alice.JoinList(Shared, Now);
        Assert.True(IsJoined());
        Assert.Equal("Unsent", Assert.Throws<EditFailureException>(() => alice.RemoveSpace(Shared)).Code);
        await alice.SyncAsync(Shared, net.Client(Alice), Now);
        alice.LeaveList(Shared);
        await alice.SyncAsync(Shared, net.Client(Alice), Now);
        Assert.Equal(0, alice.AdoptNow(Shared, Bob));
        Assert.Empty(alice.Rejected(Shared));
        alice.DismissRejected(Shared);
        alice.DismissRejected(Shared, new RecordPath(ObjectCollection.Item, "x"));
        alice.RemoveSpace(Shared);
        Assert.Single(alice.Spaces());
    }

    [Fact]
    public void ReportsItsVersion() => Assert.Matches(@"^\d+\.\d+\.\d+", AttodoLibrary.Version);
}
