using System.Reflection;

namespace Drizzle.Checks;

/// <summary>Reads and calls the game's private members, since the checks need its inner state.</summary>
internal static class Reflect
{
    private const BindingFlags Members =
        BindingFlags.Instance | BindingFlags.Public | BindingFlags.NonPublic;

    public static T Field<T>(object target, string name) =>
        (T)(target.GetType().GetField(name, Members)
            ?? throw new MissingFieldException(target.GetType().Name, name)).GetValue(target)!;

    public static object? Call(object target, string name, params object[] arguments) =>
        (target.GetType().GetMethod(name, Members)
            ?? throw new MissingMethodException(target.GetType().Name, name)).Invoke(target, arguments);
}
