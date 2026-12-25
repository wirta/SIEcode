namespace Drizzle;

/// <summary>The launcher's session, which owns the window and the graphics device.</summary>
public static class Host
{
    public static string Session =>
        Environment.GetEnvironmentVariable("DRIZZLE_SESSION") is { Length: > 0 } session
            ? session
            : throw new InvalidOperationException(
                "Drizzle runs only inside a session that the launcher starts.");
}
