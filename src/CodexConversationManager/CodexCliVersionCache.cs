using System;
using System.Globalization;
using System.IO;
using System.Runtime.InteropServices;
using System.Security;
using System.Security.Cryptography;
using System.Text;
using Microsoft.Win32.SafeHandles;

namespace CodexConversationManager;

// A hint for --version only. Candidate discovery and explicit-path precedence
// always run in the caller. No executable name or directory is read from disk.
internal static class CodexCliVersionCache
{
    private static readonly TimeSpan Lifetime = TimeSpan.FromMinutes(10);
    private const int MaxRecordBytes = 2048;

    internal static Version GetOrProbe(string path, Func<string, Version> probe, string codexHome = null)
    {
        string local;
        try
        {
            local = Environment.GetFolderPath(Environment.SpecialFolder.LocalApplicationData);
            if (string.IsNullOrWhiteSpace(codexHome)) codexHome = CodexCatalog.ResolveCodexHome();
        }
        catch (Exception e) when (Unavailable(e)) { return probe(path); }
        return GetOrProbeInRoot(path, probe, local, codexHome);
    }

    internal static Version GetOrProbeInRoot(string path, Func<string, Version> probe, string local, string codexHome)
    {
        // Keep the exact file pinned against writes and replacement through the
        // probe. An updater already holding it for write disables caching.
        FileStream candidate = null;
        try
        {
            string folder = null;
            string slot = null;
            byte[] identity = null;
            try
            {
                if (PhysicalDirectory(local) && PhysicalDirectory(codexHome))
                {
                    string root = Path.Combine(Path.GetFullPath(local), "PrismDeck");
                    string home = Path.GetFullPath(codexHome);
                    if (!Under(root, home) && !Under(home, root))
                    {
                        candidate = new FileStream(path, FileMode.Open, FileAccess.Read, FileShare.Read);
                        identity = Fingerprint(candidate, out int number);
                        if (identity != null)
                        {
                            folder = root;
                            slot = Path.Combine(root, "codex-cli-v1-" + number.ToString("x2", CultureInfo.InvariantCulture) + ".bin");
                            if (PhysicalDirectory(root) && File.Exists(slot) && RegularFile(slot))
                            {
                                Version cached = Read(slot, identity);
                                if (cached != null) return cached;
                            }
                        }
                    }
                }
            }
            catch (Exception e) when (Unavailable(e)) { }

            Version version = probe(path);
            if (slot != null && Known(version))
            {
                try { Save(folder, slot, identity, version); }
                catch (Exception e) when (Unavailable(e)) { }
            }
            return version;
        }
        finally { candidate?.Dispose(); }
    }

    private static bool Known(Version v) => v != null && (v.Major > 0 || v.Minor > 0 || v.Build > 0 || v.Revision > 0);

    private static bool Unavailable(Exception e) => e is IOException || e is UnauthorizedAccessException ||
        e is ArgumentException || e is NotSupportedException || e is SecurityException ||
        e is CryptographicException || e is EntryPointNotFoundException || e is DllNotFoundException;

    private static bool Under(string path, string root) =>
        (path.TrimEnd('\\') + "\\").StartsWith(root.TrimEnd('\\') + "\\", StringComparison.OrdinalIgnoreCase);

    private static bool PhysicalDirectory(string path)
    {
        if (string.IsNullOrWhiteSpace(path) || !Path.IsPathRooted(path) || path.StartsWith(@"\\", StringComparison.Ordinal))
            return false;
        for (var dir = new DirectoryInfo(path); dir != null; dir = dir.Parent)
            if (!dir.Exists || (dir.Attributes & FileAttributes.ReparsePoint) != 0) return false;
        return true;
    }

    private static bool RegularFile(string path) =>
        (File.GetAttributes(path) & (FileAttributes.ReparsePoint | FileAttributes.Directory)) == 0;

    // Windows change time includes in-place edits followed by a reset of the
    // last-write timestamp. Volume + file ID distinguish same-size replacements.
    // If either query is unavailable, never fall back to a timestamp-only key.
    private static byte[] Fingerprint(FileStream file, out int number)
    {
        number = 0;
        if (!BasicInfo(file.SafeFileHandle, 0, out FileBasicInfo basic, Marshal.SizeOf<FileBasicInfo>()) ||
            !FileIdentity(file.SafeFileHandle, 18, out FileIdInfo id, Marshal.SizeOf<FileIdInfo>()) ||
            basic.ChangeTime <= 0 || (id.Low == 0 && id.High == 0))
            return null;
        using var hash = SHA256.Create();
        byte[] pathKey = hash.ComputeHash(Encoding.Unicode.GetBytes(file.Name));
        number = pathKey[0] & 31;
        using var input = new MemoryStream();
        using var writer = new BinaryWriter(input);
        writer.Write(pathKey);
        writer.Write(id.Volume);
        writer.Write(id.Low);
        writer.Write(id.High);
        writer.Write(basic.Created);
        writer.Write(basic.Written);
        writer.Write(basic.ChangeTime);
        writer.Write(file.Length);
        // Also bind small executable shims in full, without scanning a large CLI.
        if (file.Length <= 65536) file.CopyTo(input);
        return hash.ComputeHash(input.GetBuffer(), 0, checked((int)input.Length));
    }

    private static Version Read(string slot, byte[] identity)
    {
        using var file = new FileStream(slot, FileMode.Open, FileAccess.Read, FileShare.Read | FileShare.Delete);
        if (file.Length <= 0 || file.Length > MaxRecordBytes) return null;
        using var reader = new BinaryReader(file);
        byte[] raw = ProtectedData.Unprotect(reader.ReadBytes((int)file.Length), identity, DataProtectionScope.CurrentUser);
        string[] fields = Encoding.ASCII.GetString(raw).Split('|');
        if (fields.Length != 2 || !long.TryParse(fields[0], NumberStyles.None, CultureInfo.InvariantCulture, out long ticks) ||
            !Version.TryParse(fields[1], out Version version) || !Known(version)) return null;
        long now = DateTime.UtcNow.Ticks;
        return ticks <= now && now - ticks < Lifetime.Ticks ? version : null;
    }

    private static void Save(string folder, string slot, byte[] identity, Version version)
    {
        Directory.CreateDirectory(folder);
        if (!PhysicalDirectory(folder) || (File.Exists(slot) && !RegularFile(slot))) return;
        // Pin the directory against replacement throughout publication.
        using var guard = OpenDirectory(folder, 0, FileShare.Read | FileShare.Write, IntPtr.Zero,
            3 /* OPEN_EXISTING */, 0x02200000 /* BACKUP_SEMANTICS | OPEN_REPARSE_POINT */, IntPtr.Zero);
        if (guard.IsInvalid || !PhysicalDirectory(folder)) return;
        string text = DateTime.UtcNow.Ticks.ToString(CultureInfo.InvariantCulture) + "|" + version;
        byte[] data = ProtectedData.Protect(Encoding.ASCII.GetBytes(text), identity, DataProtectionScope.CurrentUser);
        if (data.Length > MaxRecordBytes) return;
        // This is a disposable hint. Remove only the old directory entry and
        // create exclusively, never overwrite an existing file or link target.
        // No staging files, even on a crash. A partial record cannot pass DPAPI
        // and will be refreshed on the next successful probe.
        if (File.Exists(slot))
        {
            if (!RegularFile(slot)) return;
            File.Delete(slot);
        }
        using var file = new FileStream(slot, FileMode.CreateNew, FileAccess.Write, FileShare.None);
        file.Write(data, 0, data.Length);
    }

    [StructLayout(LayoutKind.Sequential)]
    private struct FileBasicInfo
    {
        public long Created, Accessed, Written, ChangeTime;
        public uint Attributes;
    }

    [StructLayout(LayoutKind.Sequential)]
    private struct FileIdInfo
    {
        public ulong Volume, Low, High;
    }

    [DllImport("kernel32.dll", EntryPoint = "GetFileInformationByHandleEx")]
    private static extern bool BasicInfo(SafeFileHandle file, int infoClass, out FileBasicInfo info, int size);

    [DllImport("kernel32.dll", EntryPoint = "GetFileInformationByHandleEx")]
    private static extern bool FileIdentity(SafeFileHandle file, int infoClass, out FileIdInfo info, int size);

    [DllImport("kernel32.dll", EntryPoint = "CreateFileW", CharSet = CharSet.Unicode, ExactSpelling = true)]
    private static extern SafeFileHandle OpenDirectory(string path, uint access, FileShare share,
        IntPtr security, uint creation, uint flags, IntPtr template);

}
