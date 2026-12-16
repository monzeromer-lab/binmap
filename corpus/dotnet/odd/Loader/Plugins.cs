using System;

namespace Loader;

/// A package that looks types up by name, as many do.
public static class Plugins
{
    public static object Make(string name) => Activator.CreateInstance(Type.GetType(name));

    public static object ListOf(Type of) =>
        Activator.CreateInstance(typeof(System.Collections.Generic.List<>).MakeGenericType(of));
}
