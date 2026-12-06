namespace Attodo;

/// <summary>
/// The engine refused a call. <see cref="Name"/> is the kind of failure and
/// <see cref="Code"/> the reason, as the npm package names them:
/// <list type="bullet">
/// <item><c>EditFailure</c> (<see cref="EditFailureException"/>): the engine refused an edit;
/// <c>Code</c> is <c>ReadOnly</c>, <c>Deleted</c>, <c>NotFound</c>, <c>TooLarge</c>,
/// <c>InvalidValue</c>, <c>UnknownSpace</c>…</item>
/// <item><c>SyncFailure</c> (<see cref="SyncFailureException"/>): a space couldn't be synced at all;
/// <c>Code</c> is <c>Transport:Network</c>, <c>AccessLost:SpaceDeleted</c>, <c>Blocked</c>…</item>
/// <item><c>InvalidArgument</c>: an argument didn't read (a bad date, space or object).</item>
/// <item><c>InvalidState</c>: <c>Code</c> <c>Syncing</c> (a sync of this device is already running),
/// <c>NotSyncing</c>, or <c>Busy</c>.</item>
/// <item><c>Panic</c>: a bug in the engine. The device refuses every further call.</item>
/// </list>
/// </summary>
public class AttodoException : Exception
{
    /// <summary>The kind of failure: <c>EditFailure</c>, <c>SyncFailure</c>, <c>InvalidArgument</c>, <c>InvalidState</c> or <c>Panic</c>.</summary>
    public string Name { get; }

    /// <summary>Why, as a stable name (<c>ReadOnly</c>, <c>Transport:Network</c>…).</summary>
    public string Code { get; }

    /// <summary>A failure named <paramref name="name"/>, for <paramref name="code"/>.</summary>
    public AttodoException(string name, string code, string message) : base(message)
    {
        Name = name;
        Code = code;
    }

    internal static AttodoException Of(string name, string code, string message) => name switch
    {
        "EditFailure" => new EditFailureException(code, message),
        "SyncFailure" => new SyncFailureException(code, message),
        _ => new AttodoException(name, code, message),
    };
}

/// <summary>
/// The engine refused an edit; nothing changed. <see cref="AttodoException.Code"/> says why:
/// <c>ReadOnly</c> (access to the list was lost), <c>Deleted</c>, <c>NotFound</c>,
/// <c>TooLarge</c>, <c>InvalidValue</c>, <c>UnknownSpace</c>, <c>ClockExhausted</c>…
/// </summary>
public sealed class EditFailureException(string code, string message) : AttodoException("EditFailure", code, message);

/// <summary>
/// A space couldn't be synced at all: offline, rate limited, access lost.
/// <see cref="AttodoException.Code"/> is the engine's name for it
/// (<c>Transport:Network</c>, <c>Transport:RateLimited</c>, <c>AccessLost:SpaceDeleted</c>,
/// <c>Blocked</c>…). Problems with one repo or one write are in the
/// <see cref="SyncReport"/> instead. Unsent changes are kept for the next sync.
/// </summary>
public sealed class SyncFailureException(string code, string message) : AttodoException("SyncFailure", code, message);
