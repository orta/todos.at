using System.Text.Json;
using System.Text.Json.Nodes;
using System.Text.Json.Serialization;

namespace Attodo;

/// <summary>
/// Where a new to-do goes, or when to do one (SPEC §6.1). In a shared list,
/// <see cref="Inbox"/> means <see cref="Anytime"/>: only the personal space has an inbox.
/// </summary>
[JsonConverter(typeof(WhenConverter))]
public enum When
{
    /// <summary>The personal space's Inbox.</summary>
    Inbox,
    /// <summary>Today.</summary>
    Today,
    /// <summary>This evening: in Today, under This Evening.</summary>
    Evening,
    /// <summary>Tomorrow, in Upcoming until then.</summary>
    Tomorrow,
    /// <summary>Anytime: no date.</summary>
    Anytime,
    /// <summary>Someday: set aside, no date.</summary>
    Someday,
}

/// <summary>A space's kind (SPEC §3.1).</summary>
[JsonConverter(typeof(SpaceKindConverter))]
public enum SpaceKind
{
    /// <summary>The account's private space, <c>at.todos.personalSpace</c>, key <c>self</c>.</summary>
    Personal,
    /// <summary>A list shared with an Atmosphere Group, <c>at.todos.sharedSpace</c>.</summary>
    Shared,
}

/// <summary>The state of a to-do, a project or a checklist item.</summary>
public enum TodoState
{
    /// <summary>Still to do.</summary>
    Open,
    /// <summary>Done.</summary>
    Completed,
    /// <summary>Not going to be done.</summary>
    Canceled,
}

/// <summary>The collections of objects (SPEC §4): an <see cref="ObjectRef"/>'s <c>Collection</c>.</summary>
public static class ObjectCollection
{
    /// <summary>An area.</summary>
    public const string Area = "at.todos.area";
    /// <summary>A project.</summary>
    public const string Project = "at.todos.project";
    /// <summary>A heading in a project.</summary>
    public const string Heading = "at.todos.heading";
    /// <summary>A to-do.</summary>
    public const string Item = "at.todos.item";
    /// <summary>A step of a to-do.</summary>
    public const string ChecklistItem = "at.todos.checklistItem";
    /// <summary>A tag.</summary>
    public const string Tag = "at.todos.tag";
}

/// <summary>
/// A to-do, a project or another object. <paramref name="Space"/> is a space reference
/// (<c>at:space/…</c>), <paramref name="Collection"/> an NSID
/// (see <see cref="ObjectCollection"/>), <paramref name="Id"/> its record key.
/// </summary>
public sealed record ObjectRef(string Space, string Collection, string Id);

/// <summary>
/// What a plan is about (SPEC §4.9): an object, which an <see cref="ObjectRef"/>
/// converts to, or with only <paramref name="Space"/>, a whole space.
/// </summary>
public sealed record PlanSubject(string Space, string? Collection = null, string? Id = null)
{
    /// <summary>The plan for an object.</summary>
    public static implicit operator PlanSubject(ObjectRef obj)
    {
        ArgumentNullException.ThrowIfNull(obj);
        return new(obj.Space, obj.Collection, obj.Id);
    }
}

/// <summary>
/// Where an object is, as ids in its space. References that don't hold (a
/// project that doesn't exist, a heading of another project) are left out,
/// which an object's <c>placement</c> field doesn't do (SPEC §5.8).
/// </summary>
/// <param name="Area">Its area; for a to-do in a project, the project's.</param>
/// <param name="Project">Its project.</param>
/// <param name="Heading">Its heading.</param>
/// <param name="Item">A checklist item's to-do.</param>
/// <param name="Parent">A tag's parent.</param>
public sealed record Place(string? Area, string? Project, string? Heading, string? Item, string? Parent);

/// <summary>An object, merged from every member's copy.</summary>
/// <param name="Object">The object.</param>
/// <param name="CreatedAt">When it was created, an atproto datetime.</param>
/// <param name="Fields">
/// Its registers, as its record holds them (SPEC §4); one nobody has set
/// isn't here. <c>ext</c> holds app extensions by NSID (§4.10): check one
/// against its lexicon before using it, since any app can write it.
/// </param>
/// <param name="Place">Where it is.</param>
/// <param name="Trashed">Trashed, or in something that is.</param>
/// <param name="Active">For a to-do or a project: open, and not in anything trashed, closed or archived (SPEC §6.3).</param>
public sealed record ObjectInfo(ObjectRef Object, string CreatedAt, JsonObject Fields, Place Place, bool Trashed, bool Active);

/// <summary>An object in a list, with the date that placed it there, if any.</summary>
public sealed record Listed(ObjectRef Object, DateOnly? Date = null);

/// <summary>
/// The lists of SPEC §6. <see cref="Today"/> includes <see cref="Evening"/>.
/// <see cref="Upcoming"/> has each repeat template once, with the date of its
/// next occurrence.
/// </summary>
public sealed record Lists(
    IReadOnlyList<Listed> Inbox,
    IReadOnlyList<Listed> Today,
    IReadOnlyList<Listed> Evening,
    IReadOnlyList<Listed> Upcoming,
    IReadOnlyList<Listed> Anytime,
    IReadOnlyList<Listed> Someday,
    IReadOnlyList<Listed> Logbook,
    IReadOnlyList<Listed> Trash);

/// <summary>What a list shows for one to-do or project.</summary>
/// <param name="Object">The to-do or project.</param>
/// <param name="Title">Its title, or <c>(untitled)</c>.</param>
/// <param name="Notes">Its notes, if any.</param>
/// <param name="State"><c>open</c>, <c>completed</c>, <c>canceled</c>, or a state a later version of the spec adds.</param>
/// <param name="Date">The date that placed it in the list, or else its scheduled date.</param>
/// <param name="Deadline">Its deadline, <c>YYYY-MM-DD</c>.</param>
/// <param name="Evening">Whether it's scheduled for this evening.</param>
/// <param name="Trashed">Whether it's in the Trash.</param>
/// <param name="Project">Its project's title.</param>
/// <param name="SpaceTitle">The list's title, for a to-do in a shared list.</param>
/// <param name="Area">Its area's title, or its project's area's.</param>
/// <param name="Tags">The titles of its tags, then of those the user's plan adds.</param>
/// <param name="Assignees">Who is doing it, as DIDs.</param>
/// <param name="Reminder">The user's reminder: <c>HH:MM</c>, on <paramref name="Date"/>.</param>
/// <param name="Repeats">A repeat template (SPEC §7), which can't be completed or scheduled: its instances can.</param>
public sealed record Row(
    ObjectRef Object,
    string Title,
    string? Notes,
    string State,
    DateOnly? Date,
    string? Deadline,
    bool Evening,
    bool Trashed,
    string? Project,
    string? SpaceTitle,
    string? Area,
    IReadOnlyList<string> Tags,
    IReadOnlyList<string> Assignees,
    string? Reminder,
    bool Repeats);

/// <summary>A space this device syncs.</summary>
/// <param name="Space">Its space reference.</param>
/// <param name="Kind">Personal or shared.</param>
/// <param name="Title"><c>Personal</c>, or a shared list's title (SPEC §3.4), or else its key.</param>
/// <param name="ReadOnly">The user lost access: what was synced is kept, and edits are refused.</param>
/// <param name="Joined">A shared list the user added to their apps (<see cref="Device.JoinList"/>).</param>
/// <param name="Unlisted">
/// The space host dropped the user from its writers, so the others don't see
/// their changes. Their next write puts them back, if they may write.
/// </param>
public sealed record SpaceInfo(string Space, SpaceKind Kind, string Title, bool ReadOnly, bool Joined, bool Unlisted);

/// <summary>A problem: a stable name (<c>Transport:Network</c>, <c>AccessLost:SpaceDeleted</c>, <c>Pull:Gap</c>…) and a description.</summary>
public sealed record Problem(string Name, string Message);

/// <summary>What one sync of a space did. Nothing in it needs handling: it's for showing.</summary>
public sealed record SyncReport(PullReport Pull, FlushReport Flush);

/// <summary>What a sync read.</summary>
/// <param name="Pulled">The repos it read.</param>
/// <param name="Resynced">Repos re-read from a verified snapshot, and why.</param>
/// <param name="Failed">Repos that couldn't be read this time; they're tried again next time.</param>
public sealed record PullReport(IReadOnlyList<string> Pulled, IReadOnlyList<ResyncedRepo> Resynced, IReadOnlyList<FailedRepo> Failed);

/// <summary>A repo re-read from a verified snapshot.</summary>
public sealed record ResyncedRepo(string Repo, Problem Reason);

/// <summary>A repo that couldn't be read this time.</summary>
public sealed record FailedRepo(string Repo, Problem Error);

/// <summary>What a sync sent.</summary>
/// <param name="Written">How many records were written.</param>
/// <param name="Rejected">Writes the host refused (SPEC §8.5): dropped, and kept for the user to see (<see cref="Device.Rejected"/>).</param>
/// <param name="Oversized">Records too large to write: they stay unsent.</param>
/// <param name="Deferred">Background writes held back to keep the rate-limit reserve for edits.</param>
/// <param name="Stopped">Why sending stopped early, if it did. Unsent changes go next time.</param>
public sealed record FlushReport(int Written, IReadOnlyList<RejectedWrite> Rejected, IReadOnlyList<RecordPath> Oversized, int Deferred, Problem? Stopped);

/// <summary>A write the host refused, with what it was.</summary>
public sealed record RejectedWrite(RecordPath Path, string Error, string? Title);

internal sealed class WhenConverter : JsonConverter<When>
{
    public override When Read(ref Utf8JsonReader reader, Type typeToConvert, JsonSerializerOptions options) => reader.GetString() switch
    {
        "inbox" => When.Inbox,
        "today" => When.Today,
        "evening" => When.Evening,
        "tomorrow" => When.Tomorrow,
        "anytime" => When.Anytime,
        "someday" => When.Someday,
        var s => throw new JsonException($"not a when: {s}"),
    };

    public override void Write(Utf8JsonWriter writer, When value, JsonSerializerOptions options) => writer.WriteStringValue(Name(value));

    internal static string Name(When w) => w switch
    {
        When.Inbox => "inbox",
        When.Today => "today",
        When.Evening => "evening",
        When.Tomorrow => "tomorrow",
        When.Anytime => "anytime",
        When.Someday => "someday",
        _ => throw new ArgumentOutOfRangeException(nameof(w)),
    };
}

internal sealed class SpaceKindConverter : JsonConverter<SpaceKind>
{
    public override SpaceKind Read(ref Utf8JsonReader reader, Type typeToConvert, JsonSerializerOptions options) => reader.GetString() switch
    {
        "personal" => SpaceKind.Personal,
        "shared" => SpaceKind.Shared,
        var s => throw new JsonException($"not a space kind: {s}"),
    };

    public override void Write(Utf8JsonWriter writer, SpaceKind value, JsonSerializerOptions options) => writer.WriteStringValue(Name(value));

    internal static string Name(SpaceKind k) => k switch
    {
        SpaceKind.Personal => "personal",
        SpaceKind.Shared => "shared",
        _ => throw new ArgumentOutOfRangeException(nameof(k)),
    };
}
