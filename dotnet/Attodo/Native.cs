using System.Runtime.InteropServices;

namespace Attodo;

/// <summary>
/// The C library (rust/attodo-ffi/include/attodo.h). Every function that
/// returns <c>char *</c> returns JSON text the caller frees with
/// <c>attodo_string_free</c>, so they're declared as <see cref="IntPtr"/> and
/// read with <see cref="Take"/>.
/// </summary>
internal static partial class Native
{
    private const string Lib = "attodo";

    [LibraryImport(Lib)]
    internal static partial IntPtr attodo_version();

    [LibraryImport(Lib)]
    internal static partial void attodo_string_free(IntPtr s);

    [LibraryImport(Lib, StringMarshalling = StringMarshalling.Utf8)]
    internal static partial IntPtr attodo_device_new(string me, ushort clockId, ulong seed, out DeviceHandle device);

    [LibraryImport(Lib, StringMarshalling = StringMarshalling.Utf8)]
    internal static partial IntPtr attodo_device_load(string saved, out DeviceHandle device);

    [LibraryImport(Lib)]
    internal static partial void attodo_device_free(IntPtr device);

    [LibraryImport(Lib, StringMarshalling = StringMarshalling.Utf8)]
    internal static partial IntPtr attodo_device_call(DeviceHandle device, string method, string? args);

    [LibraryImport(Lib, StringMarshalling = StringMarshalling.Utf8)]
    internal static partial IntPtr attodo_sync_start(DeviceHandle device, string space, ulong nowMicros);

    [LibraryImport(Lib, StringMarshalling = StringMarshalling.Utf8)]
    internal static partial IntPtr attodo_sync_resume(DeviceHandle device, string answer);

    [LibraryImport(Lib)]
    internal static partial void attodo_sync_cancel(DeviceHandle device);

    [LibraryImport(Lib)]
    internal static partial IntPtr attodo_sim_new();

    [LibraryImport(Lib)]
    internal static partial void attodo_sim_free(IntPtr sim);

    [LibraryImport(Lib, StringMarshalling = StringMarshalling.Utf8)]
    internal static partial IntPtr attodo_sim_call(SimHandle sim, string method, string? args);

    [LibraryImport(Lib, StringMarshalling = StringMarshalling.Utf8)]
    internal static partial IntPtr attodo_sim_answer(SimHandle sim, string did, string request);

    /// <summary>A string the library returned, freed.</summary>
    internal static string Take(IntPtr p)
    {
        if (p == IntPtr.Zero)
        {
            throw new AttodoException("Panic", "Panic", "the attodo library returned nothing");
        }
        try
        {
            return Marshal.PtrToStringUTF8(p)!;
        }
        finally
        {
            attodo_string_free(p);
        }
    }

    internal static string Version => Marshal.PtrToStringUTF8(attodo_version())!;
}

/// <summary>An <c>AttodoDevice *</c>, freed with <c>attodo_device_free</c>.</summary>
internal sealed class DeviceHandle : SafeHandle
{
    public DeviceHandle() : base(IntPtr.Zero, ownsHandle: true) { }

    public override bool IsInvalid => handle == IntPtr.Zero;

    protected override bool ReleaseHandle()
    {
        Native.attodo_device_free(handle);
        return true;
    }
}

/// <summary>An <c>AttodoSim *</c>, freed with <c>attodo_sim_free</c>.</summary>
internal sealed class SimHandle : SafeHandle
{
    public SimHandle() : base(IntPtr.Zero, ownsHandle: true) { }

    internal SimHandle(IntPtr sim) : base(IntPtr.Zero, ownsHandle: true) => SetHandle(sim);

    public override bool IsInvalid => handle == IntPtr.Zero;

    protected override bool ReleaseHandle()
    {
        Native.attodo_sim_free(handle);
        return true;
    }
}

/// <summary>The C library's version, which is the engine's.</summary>
public static class AttodoLibrary
{
    /// <summary>The engine's version, e.g. <c>0.1.5</c>. Loads the native library.</summary>
    public static string Version => Native.Version;
}
