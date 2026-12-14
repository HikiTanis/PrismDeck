using System;
using System.Collections.Generic;
using System.IO;
using System.Linq;
using System.Runtime.InteropServices;
using System.Security;
using System.Security.Cryptography;
using System.Text;
using Microsoft.Win32.SafeHandles;

namespace CodexConversationManager;

// Advisory only. The caller discovers files and verifies Size, Count and the
// SHA-256 of the bytes actually decoded before using any of the scalar fields.
internal sealed class CodexSessionIndex
{
    internal sealed class Entry
    {
        public long Size, Count;
        public string Hash;
        public Dictionary<string, string> Fields;

        internal Entry Copy() => new() { Size = Size, Count = Count, Hash = Hash, Fields = new(Fields) };
    }

    private const string FileName = "codex-session-index-v1.sqlite";
    private const string Table = "blocks(owner TEXT, part INTEGER, payload BLOB, updated INTEGER, PRIMARY KEY(owner,part))";
    private const int Parts = 16, MaxEntries = 16384, PartBytes = 512 * 1024;
    private const int MaxDbBytes = 32 * 1024 * 1024;
    private readonly string folder, home, owner;
    private readonly Dictionary<string, Entry> entries = new(StringComparer.Ordinal);
    private readonly Dictionary<string, string> pathKeys = new(StringComparer.Ordinal);
    private int dirty;

    private CodexSessionIndex(string home, string folder)
    {
        this.home = home;
        this.folder = folder;
        owner = Key(home);
    }

    private static string Key(string path)
    {
        using var sha = new SHA256Cng();
        return Convert.ToBase64String(sha.ComputeHash(Encoding.Unicode.GetBytes(path)));
    }

    // Reuse the digest during Put and the final inventory pass. Paths never
    // leave this instance, including when the SQLite connection is opened.
    private string PathKey(string path)
    {
        lock (pathKeys)
            if (pathKeys.TryGetValue(path, out var known)) return known;
        string key = Key(path);
        lock (pathKeys)
            if (pathKeys.Count < MaxEntries) pathKeys[path] = key;
        return key;
    }

    private static int Part(string key) => key[0] & (Parts - 1);
    private byte[] Entropy(int part) => Encoding.ASCII.GetBytes(FileName + "/" + owner + "/" + (char)part);

    internal static CodexSessionIndex Open(string home)
    {
        try
        {
            string local = Environment.GetEnvironmentVariable("LOCALAPPDATA");
            if (string.IsNullOrWhiteSpace(local) || !Path.IsPathRooted(local))
                local = Environment.GetFolderPath(Environment.SpecialFolder.LocalApplicationData);
            return OpenInRoot(home, local);
        }
        catch (Exception e) when (Unavailable(e)) { return null; }
    }

    internal static CodexSessionIndex OpenInRoot(string home, string local)
    {
        try
        {
            if (!Physical(local) || !Physical(home)) return null;
            home = Path.GetFullPath(home).TrimEnd('\\') + "\\";
            string folder = Path.Combine(Path.GetFullPath(local), "PrismDeck") + "\\";
            if (folder.StartsWith(home, StringComparison.OrdinalIgnoreCase) ||
                home.StartsWith(folder, StringComparison.OrdinalIgnoreCase)) return null;
            var cache = new CodexSessionIndex(home, folder);
            if (!Directory.Exists(folder)) return cache;
            if (!Physical(folder)) return null;
            if (File.Exists(Path.Combine(folder, FileName))) cache.Load();
            return cache;
        }
        catch (Exception e) when (Unavailable(e)) { return null; }
    }

    internal bool TryGet(string path, out Entry entry)
    {
        entry = null;
        try
        {
            string id = PathKey(path);
            lock (entries)
            {
                if (!entries.TryGetValue(id, out var found)) return false;
                entry = found.Copy();
                return true;
            }
        }
        catch (Exception e) when (Unavailable(e)) { return false; }
    }

    private static bool Valid(Entry e) => e != null && e.Count > 0 && e.Size >= e.Count &&
        e.Hash?.Length == 44 && Convert.FromBase64String(e.Hash).Length == 32 &&
        e.Fields != null && e.Fields.Count <= 64 &&
        e.Fields.Sum(p => (long)p.Key.Length + (p.Value?.Length ?? 0)) <= 8192;

    internal void Put(string path, Entry entry)
    {
        try
        {
            if (!Valid(entry)) return;
            string id = PathKey(path);
            lock (entries)
            {
                if (entries.Count >= MaxEntries && !entries.ContainsKey(id)) return;
                entries[id] = entry.Copy();
                dirty |= 1 << Part(id);
            }
        }
        catch (Exception e) when (Unavailable(e)) { }
    }

    internal void Save(IEnumerable<string> observedPaths)
    {
        try
        {
            var pending = new Dictionary<int, byte[]>();
            lock (entries)
            {
                // Prune only after the caller reports a completed inventory.
                var stale = new HashSet<string>(entries.Keys, StringComparer.Ordinal);
                foreach (string path in observedPaths) stale.Remove(PathKey(path));
                foreach (string id in stale)
                {
                    entries.Remove(id);
                    dirty |= 1 << Part(id);
                }
                if (dirty == 0) return;
                for (int i = 0; i < Parts; i++)
                    if ((dirty & (1 << i)) != 0) pending.Add(i, Encode(i));
                dirty = 0;
            }
            // No SQLite lock is held while scanning, hashing, or running DPAPI.
            WithDb(true, db =>
            {
                Sql(db, "BEGIN IMMEDIATE");
                Sql(db, "CREATE TABLE IF NOT EXISTS " + Table);
                // Bound the entire database, even when users switch homes.
                Sql(db, $"DELETE FROM blocks WHERE owner <> '{owner}' AND owner NOT IN " +
                    $"(SELECT owner FROM blocks WHERE owner <> '{owner}' GROUP BY owner ORDER BY MAX(updated) DESC LIMIT 1)");
                foreach (var item in pending)
                {
                    if (item.Value == null)
                        Sql(db, $"DELETE FROM blocks WHERE owner='{owner}' AND part={item.Key}");
                    else
                        Sql(db, $"INSERT OR REPLACE INTO blocks VALUES('{owner}',{item.Key},?1,{DateTime.UtcNow.Ticks})", item.Value);
                }
                Sql(db, "COMMIT");
            });
        }
        catch (Exception e) when (Unavailable(e)) { }
    }

    private byte[] Encode(int part)
    {
        using var data = new MemoryStream();
        using var writer = new BinaryWriter(data);
        foreach (var item in entries)
        {
            if (Part(item.Key) != part) continue;
            long start = data.Length;
            var value = item.Value;
            writer.Write(item.Key);
            writer.Write(value.Size);
            writer.Write(value.Count);
            writer.Write(value.Hash);
            writer.Write(value.Fields.Count);
            foreach (var field in value.Fields)
            {
                writer.Write(field.Key);
                writer.Write(field.Value != null);
                if (field.Value != null) writer.Write(field.Value);
            }
            if (data.Length > PartBytes)
            {
                data.SetLength(start);
                break;
            }
        }
        return data.Length == 0 ? null : ProtectedData.Protect(data.ToArray(), Entropy(part), DataProtectionScope.CurrentUser);
    }

    private void Load()
    {
        var blocks = new Dictionary<int, byte[]>();
        WithDb(false, db =>
        {
            Sql(db, $"SELECT part,payload FROM blocks WHERE owner='{owner}' LIMIT {Parts}", row: stmt =>
            {
                int part = sqlite3_column_int(stmt, 0);
                int size = sqlite3_column_bytes(stmt, 1);
                if (part < 0 || part >= Parts || size <= 0 || size > PartBytes + 4096) return;
                var buffer = new byte[size];
                IntPtr ptr = sqlite3_column_blob(stmt, 1);
                if (ptr == IntPtr.Zero) return;
                Marshal.Copy(ptr, buffer, 0, size);
                blocks.Add(part, buffer);
            });
        });
        foreach (var block in blocks)
        {
            try
            {
                byte[] plain = ProtectedData.Unprotect(block.Value, Entropy(block.Key), DataProtectionScope.CurrentUser);
                if (plain.Length > PartBytes) continue;
                using var input = new MemoryStream(plain);
                using var reader = new BinaryReader(input);
                while (input.Position < input.Length && entries.Count < MaxEntries)
                {
                    string id = reader.ReadString();
                    var value = new Entry { Size = reader.ReadInt64(), Count = reader.ReadInt64(), Hash = reader.ReadString(), Fields = new() };
                    int count = reader.ReadInt32();
                    if (count < 0 || count > 64 || id.Length != 44 || Part(id) != block.Key) break;
                    for (int i = 0; i < count; i++)
                        value.Fields.Add(reader.ReadString(), reader.ReadBoolean() ? reader.ReadString() : null);
                    if (Valid(value)) entries.Add(id, value);
                }
            }
            catch (Exception e) when (Unavailable(e)) { dirty |= 1 << block.Key; }
        }
    }

    private static bool Unavailable(Exception e) => e is IOException or UnauthorizedAccessException or
        ArgumentException or FormatException or NotSupportedException or SecurityException or
        CryptographicException or EntryPointNotFoundException or DllNotFoundException;

    private static bool Physical(string path)
    {
        if (string.IsNullOrWhiteSpace(path) || path.Length < 3 || path[1] != ':' || (path[2] != '\\' && path[2] != '/'))
            return false;
        for (var dir = new DirectoryInfo(path); dir != null; dir = dir.Parent)
            if (!dir.Exists || (dir.Attributes & FileAttributes.ReparsePoint) != 0) return false;
        return true;
    }

    private static string VolumePath(SafeFileHandle guard)
    {
        var name = new StringBuilder(1024);
        uint length = GetFinalPathNameByHandle(guard, name, (uint)name.Capacity, 1);
        if (length == 0 || length >= name.Capacity) throw new IOException("Unavailable session index directory.");
        return name.ToString().TrimEnd('\\') + "\\";
    }

    private static SafeFileHandle Pin(string path) => OpenDirectory(path, 0, FileShare.ReadWrite, IntPtr.Zero, 3, 0x02200000, IntPtr.Zero);

    private void WithDb(bool write, Action<IntPtr> work)
    {
        string local = Path.GetDirectoryName(folder.TrimEnd('\\'));
        if (!Physical(home) || !Physical(local)) return;
        using var homeHandle = Pin(home.TrimEnd('\\'));
        using var localHandle = Pin(local);
        if (homeHandle.IsInvalid || localHandle.IsInvalid) return;
        // Also detect overlaps obscured by DOS short names and drive aliases.
        string source = VolumePath(homeHandle);
        string target = VolumePath(localHandle) + "PrismDeck\\";
        if (source.StartsWith(target, StringComparison.OrdinalIgnoreCase) ||
            target.StartsWith(source, StringComparison.OrdinalIgnoreCase)) return;
        if (write) Directory.CreateDirectory(folder);
        if (!Physical(folder)) return;
        using var guard = Pin(folder.TrimEnd('\\'));
        if (guard.IsInvalid || !Physical(folder) || !VolumePath(guard).Equals(target, StringComparison.OrdinalIgnoreCase) ||
            Directory.EnumerateFileSystemEntries(folder, FileName + "-*").Any()) return;
        string path = Path.Combine(folder, FileName);
        bool exists = File.Exists(path);
        if (exists && (File.GetAttributes(path) & FileAttributes.ReparsePoint) != 0) return;
        using var file = new FileStream(path, write && !exists ? FileMode.CreateNew : FileMode.Open,
            write ? FileAccess.ReadWrite : FileAccess.Read, FileShare.ReadWrite);
        if ((File.GetAttributes(path) & FileAttributes.ReparsePoint) != 0 ||
            !StandardInfo(file.SafeFileHandle, 1, out FileStandardInfo info, Marshal.SizeOf<FileStandardInfo>()) ||
            info.Links != 1 || file.Length > MaxDbBytes || (!write && file.Length == 0)) return;
        IntPtr db = IntPtr.Zero;
        try
        {
            Check(sqlite3_open_v2(Utf8(path), out db, write ? 2 : 1, IntPtr.Zero));
            Check(sqlite3_busy_timeout(db, 35));
            Sql(db, "PRAGMA trusted_schema=OFF");
            Sql(db, "PRAGMA temp_store=MEMORY");
            if (file.Length != 0)
            {
                bool valid = false;
                Sql(db, "PRAGMA application_id", row: stmt => valid = sqlite3_column_int(stmt, 0) == 0x50445331);
                if (!valid) return;
                Sql(db, "PRAGMA page_size", row: stmt => valid = sqlite3_column_int(stmt, 0) == 4096);
                if (!valid) return;
                Sql(db, $"SELECT 1 FROM sqlite_master WHERE sql <> 'CREATE TABLE {Table}' LIMIT 1", row: stmt => valid = false);
                if (!valid) return;
            }
            if (write)
            {
                Sql(db, "PRAGMA page_size=4096");
                Sql(db, "PRAGMA journal_mode=MEMORY");
                Sql(db, "PRAGMA max_page_count=8192");
                if (file.Length == 0) Sql(db, "PRAGMA application_id=0x50445331");
            }
            work(db);
        }
        finally { if (db != IntPtr.Zero) sqlite3_close_v2(db); }
    }

    private static void Check(int rc)
    {
        if (rc != 0) throw new IOException("Session index unavailable (" + rc + ").");
    }

    private static byte[] Utf8(string text) => Encoding.UTF8.GetBytes(text + "\0");

    // SQL includes only fixed identifiers, base64 digests and internal integers.
    private static void Sql(IntPtr db, string sql, byte[] blob = null, Action<IntPtr> row = null)
    {
        Check(sqlite3_prepare_v2(db, Utf8(sql), -1, out var stmt, IntPtr.Zero));
        try
        {
            if (blob != null) Check(sqlite3_bind_blob(stmt, 1, blob, blob.Length, new IntPtr(-1)));
            int rc;
            while ((rc = sqlite3_step(stmt)) == 100) row?.Invoke(stmt);
            if (rc != 101) Check(rc);
        }
        finally { sqlite3_finalize(stmt); }
    }

    [StructLayout(LayoutKind.Sequential)]
    private struct FileStandardInfo
    {
        public long Allocated, Size;
        public uint Links;
        public byte DeletePending, Directory;
    }

    [DllImport("kernel32.dll", EntryPoint = "CreateFileW", CharSet = CharSet.Unicode, ExactSpelling = true)]
    private static extern SafeFileHandle OpenDirectory(string path, uint access, FileShare share,
        IntPtr security, uint creation, uint flags, IntPtr template);
    [DllImport("kernel32.dll", EntryPoint = "GetFileInformationByHandleEx")]
    private static extern bool StandardInfo(SafeFileHandle file, int infoClass, out FileStandardInfo info, int size);
    [DllImport("kernel32.dll", CharSet = CharSet.Unicode)]
    private static extern uint GetFinalPathNameByHandle(SafeFileHandle file, StringBuilder name, uint size, uint flags);

    private const string Lib = "winsqlite3.dll";
    [DllImport(Lib, CallingConvention = CallingConvention.Cdecl)] private static extern int sqlite3_open_v2(byte[] name, out IntPtr db, int flags, IntPtr vfs);
    [DllImport(Lib, CallingConvention = CallingConvention.Cdecl)] private static extern int sqlite3_close_v2(IntPtr db);
    [DllImport(Lib, CallingConvention = CallingConvention.Cdecl)] private static extern int sqlite3_busy_timeout(IntPtr db, int ms);
    [DllImport(Lib, CallingConvention = CallingConvention.Cdecl)] private static extern int sqlite3_prepare_v2(IntPtr db, byte[] sql, int len, out IntPtr stmt, IntPtr tail);
    [DllImport(Lib, CallingConvention = CallingConvention.Cdecl)] private static extern int sqlite3_step(IntPtr stmt);
    [DllImport(Lib, CallingConvention = CallingConvention.Cdecl)] private static extern int sqlite3_finalize(IntPtr stmt);
    [DllImport(Lib, CallingConvention = CallingConvention.Cdecl)] private static extern int sqlite3_bind_blob(IntPtr stmt, int i, byte[] val, int len, IntPtr mode);
    [DllImport(Lib, CallingConvention = CallingConvention.Cdecl)] private static extern int sqlite3_column_int(IntPtr stmt, int i);
    [DllImport(Lib, CallingConvention = CallingConvention.Cdecl)] private static extern int sqlite3_column_bytes(IntPtr stmt, int i);
    [DllImport(Lib, CallingConvention = CallingConvention.Cdecl)] private static extern IntPtr sqlite3_column_blob(IntPtr stmt, int i);
}
