namespace Drizzle;

public static class Paths
{
    public static string Root { get; } = FindRoot();

    public static string SettingsFile => Path.Combine(Root, "settings.json");

    public static string EffectFile(string name) =>
        Path.Combine(Root, "Content", "Effects", name + ".fx");

    private static string FindRoot()
    {
        for (var folder = new DirectoryInfo(AppContext.BaseDirectory);
             folder is not null;
             folder = folder.Parent)
        {
            if (File.Exists(Path.Combine(folder.FullName, "settings.json")))
            {
                return folder.FullName;
            }
        }
        throw new DirectoryNotFoundException("No settings.json above " + AppContext.BaseDirectory);
    }
}
