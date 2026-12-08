# Attodo for .NET

The attodo sync engine for C#: to-dos on [atproto](https://atproto.com) permissioned spaces, merged field by field and verified against each repo's commits. It isn't a port. It calls the Rust engine through its C library ([`rust/attodo-ffi`](../rust/attodo-ffi)), so a .NET app agrees with every other attodo app on what's done, what's in Today and what each list holds.

It targets .NET 8 and later, is trimming- and AOT-safe, and has no dependencies beyond the native library.

## Build it

There is no NuGet release yet. Build the native library, then reference the project:

```sh
dotnet/build-native.sh            # cargo build -p attodo-ffi --release: needs Rust
dotnet test dotnet/Attodo.slnx    # optional: the tests run on the simulated network
```

```xml
<ProjectReference Include="path/to/todos.at/dotnet/Attodo/Attodo.csproj" />
```

`Attodo.csproj` copies `rust/target/release/libattodo.{dylib,so}` or `attodo.dll` next to your app, and `dotnet pack` puts it under `runtimes/<rid>/native/`. Point `AttodoNativeDir` and `AttodoRid` at another build to cross-compile, or set `AttodoRuntimesDir` to a folder of `<rid>/native/` builds to pack several platforms.

## Use

```csharp
using Attodo;

var me = "did:plc:alice";
var personal = $"at:space/{me}/at.todos.personalSpace/self";
var today = DateOnly.FromDateTime(DateTime.Now);       // the user's local date

using var device = Device.Create(me);                   // or Device.Load(saved)
device.AddSpace(personal, SpaceKind.Personal);

var milk = device.AddTodo(personal, "Buy milk", When.Today, today);
device.ToggleDone(milk);

// Your ITransport, or the in-memory network for demos and tests.
using var net = new SimNetwork();
net.CreateSpace(personal);
var report = await device.SyncAsync(personal, net.Client(me));

foreach (var row in device.Rows(device.Lists(today).Logbook, today))
    Console.WriteLine($"✔ {row.Title}");

File.WriteAllText("device.json", device.ToJson());     // keep it: it holds unsent changes
```

Edits apply at once, offline too, and go with the next sync. `Device` is thread-safe, and you can edit it while `SyncAsync` waits on the network. A refused edit throws `EditFailureException`; a space that can't be synced at all throws `SyncFailureException`. Both carry the engine's `Code`.

`ITransport` is where the network goes: five calls (`listWriters`, `listRepoOps`, `getRecord`, `getSnapshot`, `applyWrites`), routed to the right host with OAuth and space credentials. The engine verifies what comes back. See [the guide](../docs/csharp.md) and [`attodo-atproto`](../js/atproto/src/transport.ts), the JavaScript transport, for a complete one.
