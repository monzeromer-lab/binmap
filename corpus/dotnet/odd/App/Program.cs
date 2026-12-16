using System.Text.Json;
using Loader;

// Each of these works on .NET, and cannot be followed when it is compiled.
var type = Type.GetType(args.Length > 0 ? args[0] : "Plugin");
Console.WriteLine(type?.GetMethod("Run")?.Name ?? "nothing");
Console.WriteLine(Plugins.ListOf(typeof(Plugin)));
Console.WriteLine(JsonSerializer.Serialize(new Plugin { Size = 3 }));

class Plugin
{
    public int Size { get; set; }

    public void Run() { }
}
