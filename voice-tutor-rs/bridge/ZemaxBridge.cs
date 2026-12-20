using System;
using System.Collections;
using System.Collections.Generic;
using System.Globalization;
using System.IO;
using System.Reflection;
using System.Text;
using System.Text.RegularExpressions;
using System.Web.Script.Serialization;
using ZOSAPI;
using ZOSAPI.Analysis;
using ZOSAPI.Editors;
using ZOSAPI.Editors.LDE;
using ZOSAPI.Editors.MFE;
using ZOSAPI.SystemData;
using ZOSAPI.Tools;
using ZOSAPI.Tools.General;
using ZOSAPI.Tools.Optimization;

namespace ZemaxBridge
{
    internal static class Program
    {
        private static string _zemaxDir = null;

        [STAThread]
        private static int Main(string[] args)
        {
            _zemaxDir = FindZemaxDir();
            AppDomain.CurrentDomain.AssemblyResolve += OnAssemblyResolve;
            return Runner.Run(args, _zemaxDir);
        }

        private static string FindZemaxDir()
        {
            string envDir = Environment.GetEnvironmentVariable("ZEMAX_DIR");
            if (!string.IsNullOrEmpty(envDir) && Directory.Exists(envDir))
                return envDir;

            try
            {
                string[] roots = {
                    @"C:\Program Files",
                    @"D:\Program Files"
                };
                foreach (var root in roots)
                {
                    if (!Directory.Exists(root)) continue;
                    foreach (var d in Directory.GetDirectories(root, "*OpticStudio*"))
                    {
                        if (File.Exists(Path.Combine(d, "ZOSAPI_Interfaces.dll")))
                            return d;
                    }
                }
            }
            catch { }
            return @"C:\Program Files\Ansys Zemax OpticStudio 2023 R1.00";
        }

        private static Assembly OnAssemblyResolve(object sender, ResolveEventArgs args)
        {
            try
            {
                string name = new AssemblyName(args.Name).Name + ".dll";
                if (!string.IsNullOrEmpty(_zemaxDir))
                {
                    string p = Path.Combine(_zemaxDir, name);
                    if (File.Exists(p))
                        return Assembly.LoadFrom(p);
                }
            }
            catch { }
            return null;
        }
    }

    internal static class Runner
    {
        private static string _zemaxDir = null;
        private static IZOSAPI_Connection _conn = null;
        private static IZOSAPI_Application _app = null;
        private static readonly JavaScriptSerializer Json = new JavaScriptSerializer
        {
            MaxJsonLength = 32 * 1024 * 1024
        };

        internal static int Run(string[] args, string zemaxDir)
        {
            _zemaxDir = zemaxDir;
            Console.InputEncoding = new UTF8Encoding(false);
            Console.OutputEncoding = new UTF8Encoding(false);

            AppDomain.CurrentDomain.ProcessExit += (s, e) => DisconnectSafe();
            Console.CancelKeyPress += (s, e) => { DisconnectSafe(); };

            if (args != null && args.Length > 0 && args[0] == "--self-check")
            {
                try
                {
                    var names = ListAnalysesCore();
                    WriteResp(new Dictionary<string, object>
                    {
                        { "ok", true },
                        { "zemax_dir", _zemaxDir ?? "" },
                        { "analysis_count", names.Count }
                    });
                    return 0;
                }
                catch (Exception ex)
                {
                    WriteResp(new Dictionary<string, object>
                    {
                        { "ok", false },
                        { "error", ex.Message }
                    });
                    return 1;
                }
            }

            string line;
            while ((line = Console.In.ReadLine()) != null)
            {
                line = line.Trim().TrimStart('\uFEFF');
                if (line.Length == 0) continue;

                Dictionary<string, object> req;
                try
                {
                    req = Json.Deserialize<Dictionary<string, object>>(line);
                }
                catch (Exception ex)
                {
                    WriteResp(new Dictionary<string, object>
                    {
                        { "ok", false },
                        { "error", "invalid json: " + ex.Message }
                    });
                    continue;
                }

                string id = GetStr(req, "id", "");
                string cmd = GetStr(req, "cmd", "");
                Dictionary<string, object> p = GetDict(req, "params");

                if (cmd == "shutdown")
                {
                    DisconnectSafe();
                    WriteResp(new Dictionary<string, object> { { "id", id }, { "ok", true } });
                    break;
                }

                try
                {
                    object data = Dispatch(cmd, p);
                    WriteResp(new Dictionary<string, object>
                    {
                        { "id", id },
                        { "ok", true },
                        { "data", data }
                    });
                }
                catch (Exception ex)
                {
                    WriteResp(new Dictionary<string, object>
                    {
                        { "id", id },
                        { "ok", false },
                        { "error", ex.Message },
                        { "error_type", ex.GetType().Name }
                    });
                }
            }

            DisconnectSafe();
            return 0;
        }

        private static void WriteResp(Dictionary<string, object> obj)
        {
            Console.Out.WriteLine(Json.Serialize(obj));
            Console.Out.Flush();
        }

        private static object Dispatch(string cmd, Dictionary<string, object> p)
        {
            switch (cmd)
            {
                case "ping":
                    return new Dictionary<string, object>
                    {
                        { "connected", _app != null },
                        { "alive", _conn != null && SafeIsAlive() },
                        { "zemax_dir", _zemaxDir ?? "" }
                    };
                case "list_analyses":
                    return ListAnalysesCore();
                case "connect":
                    return ConnectCore();
                case "disconnect":
                    DisconnectSafe();
                    return new Dictionary<string, object> { { "disconnected", true } };
                case "read_lde":
                    return ReadLdeCore(EnsureSystem());
                case "run_analysis_raw":
                    return RunAnalysisRawCore(EnsureSystem(), GetStr(p, "analysis", ""), GetBool(p, "keep_open", false));
                case "open_analysis":
                    return OpenAnalysisCore(EnsureSystem(), GetStr(p, "analysis", ""), GetBool(p, "force_new", false));
                case "close_analysis":
                    return CloseAnalysisCore(EnsureSystem(), GetStr(p, "analysis", ""), GetBool(p, "close_all", false));
                case "read_merit":
                    return ReadMeritCore(EnsureSystem());
                case "backup":
                    return BackupCore(EnsureSystem(), GetStr(p, "path", ""));
                case "load":
                    return LoadCore(EnsureSystem(), GetStr(p, "path", ""));
                case "snapshot":
                    return CaptureSnapshotCore(EnsureSystem());
                case "restore_snapshot":
                    return RestoreSnapshotCore(EnsureSystem(), GetDict(p, "snapshot"));
                case "edit_zemax":
                    return EditZemaxCore(EnsureSystem(), p);
                case "run_optimize":
                    return RunOptimizeCore(EnsureSystem(), p);
                case "scan_param":
                    return ScanParamCore(EnsureSystem(), p);
                case "quick_focus":
                    return QuickFocusCore(EnsureSystem());
                default:
                    throw new ArgumentException("unknown cmd: " + cmd);
            }
        }

        private static bool SafeIsAlive()
        {
            try { return _conn != null && _conn.IsAlive; }
            catch { return false; }
        }

        private static List<string> ListAnalysesCore()
        {
            var names = new List<string>(Enum.GetNames(typeof(AnalysisIDM)));
            names.Sort(StringComparer.Ordinal);
            return names;
        }

        private static Dictionary<string, object> ConnectCore()
        {
            if (_app != null && SafeIsAlive())
            {
                try
                {
                    int n = _app.PrimarySystem.LDE.NumberOfSurfaces;
                    return new Dictionary<string, object>
                    {
                        { "surfaces", n },
                        { "reused", true },
                        { "encoding", GetTxtEncodingName() }
                    };
                }
                catch
                {
                    DisconnectSafe();
                }
            }

            if (!ZOSAPI_NetHelper.ZOSAPI_Initializer.Initialize())
            {
                // Fallback: initialize using explicit directory
                if (!string.IsNullOrEmpty(_zemaxDir))
                    ZOSAPI_NetHelper.ZOSAPI_Initializer.Initialize(_zemaxDir);
            }

            _conn = new ZOSAPI_Connection();
            _app = _conn.ConnectAsExtension(0);
            if (_app == null || !_app.IsValidLicenseForAPI)
            {
                DisconnectSafe();
                throw new InvalidOperationException(
                    "OpticStudio 不在交互扩展模式,或连接位已被占用。" +
                    "请点菜单 编程 → 交互扩展,把弹出的小窗留着别关(建议取消勾选“连接断开时，自动关闭”)。");
            }
            try { _app.BeginMessageLogging(); } catch { }

            IOpticalSystem oss = _app.PrimarySystem;
            return new Dictionary<string, object>
            {
                { "surfaces", oss.LDE.NumberOfSurfaces },
                { "reused", false },
                { "encoding", GetTxtEncodingName() }
            };
        }

        private static IOpticalSystem EnsureSystem()
        {
            if (_app == null || !SafeIsAlive())
            {
                ConnectCore();
            }
            return _app.PrimarySystem;
        }

        private static void DisconnectSafe()
        {
            try
            {
                if (_app != null)
                {
                    // In Interactive Extension mode, CloseApplication() ONLY closes the extension link,
                    // keeping the user's OpticStudio GUI open.
                    _app.CloseApplication();
                }
            }
            catch { }
            _app = null;
            _conn = null;
        }

        private static string GetTxtEncodingName()
        {
            try
            {
                string pref = _app.Preferences.General.TXTFileEncoding.ToString();
                if (pref.IndexOf("Unicode", StringComparison.OrdinalIgnoreCase) >= 0)
                    return "utf-16-le";
                if (pref.IndexOf("ANSI", StringComparison.OrdinalIgnoreCase) >= 0)
                    return "ansi";
            }
            catch { }
            return "utf-8";
        }

        private static Encoding ResolveTxtEncoding()
        {
            string name = GetTxtEncodingName();
            if (name == "utf-16-le") return Encoding.Unicode;
            if (name == "ansi") return Encoding.Default;
            return Encoding.UTF8;
        }

        private static object SanitizeDouble(double v, bool isRadius)
        {
            if (double.IsNaN(v) || double.IsInfinity(v)) return "无穷大";
            if (isRadius && v == 0.0) return "无穷大(0)";
            return v;
        }

        private static object SanitizeNum(double v)
        {
            if (double.IsNaN(v) || double.IsInfinity(v)) return null;
            return Math.Round(v, 6);
        }

        private static object IsSolveVar(IEditorCell cell)
        {
            try
            {
                return cell.Solve.ToString().Trim() == "Variable";
            }
            catch
            {
                return null;
            }
        }

        private static string GetSolveStr(IEditorCell cell)
        {
            try
            {
                string s = cell.Solve.ToString().Trim();
                return string.IsNullOrEmpty(s) ? "Fixed" : s;
            }
            catch
            {
                return "";
            }
        }

        private static Dictionary<string, object> ReadLdeCore(IOpticalSystem oss)
        {
            ILensDataEditor lde = oss.LDE;
            var rows = new List<Dictionary<string, object>>();
            int nSurf = lde.NumberOfSurfaces;

            for (int i = 0; i < nSurf; i++)
            {
                ILDERow s = lde.GetSurfaceAt(i);
                var row = new Dictionary<string, object>();
                row["面序号"] = i;
                if (i == 0)
                    row["角色"] = "物面(OBJ)";
                else if (i == nSurf - 1)
                    row["角色"] = "像面(IMA,不可设材料或光学厚度)";
                try
                {
                    if (s.IsStop)
                    {
                        row["是否光阑"] = true;
                        if (!row.ContainsKey("角色")) row["角色"] = "光阑(STOP)";
                    }
                }
                catch { }
                string stype = "?";
                try { stype = s.Type.ToString(); } catch { }
                row["类型"] = stype;
                try { row["注释"] = s.Comment ?? ""; } catch { row["注释"] = "?"; }
                try { row["半径"] = SanitizeDouble(s.Radius, true); } catch { row["半径"] = "?"; }
                try
                {
                    row["半径是变量"] = IsSolveVar(s.RadiusCell);
                    string rs = GetSolveStr(s.RadiusCell);
                    if (rs != "" && rs != "Fixed" && rs != "Variable") row["半径求解"] = rs;
                }
                catch { row["半径是变量"] = null; }
                try { row["厚度"] = SanitizeDouble(s.Thickness, false); } catch { row["厚度"] = "?"; }
                try
                {
                    row["厚度是变量"] = IsSolveVar(s.ThicknessCell);
                    string ts = GetSolveStr(s.ThicknessCell);
                    if (ts != "" && ts != "Fixed" && ts != "Variable") row["厚度求解"] = ts;
                }
                catch { row["厚度是变量"] = null; }
                try
                {
                    row["材料"] = s.Material ?? "";
                    string ms = GetSolveStr(s.MaterialCell);
                    if (ms != "" && ms != "Fixed") row["材料求解"] = ms;
                }
                catch { row["材料"] = "?"; }
                try { row["半口径"] = SanitizeDouble(s.SemiDiameter, false); } catch { row["半口径"] = "?"; }
                try
                {
                    double msd = s.MechanicalSemiDiameter;
                    if (!double.IsNaN(msd) && !double.IsInfinity(msd) && msd > 0)
                        row["机械半口径"] = Math.Round(msd, 6);
                }
                catch { }
                try
                {
                    double conic = s.Conic;
                    row["圆锥系数"] = SanitizeNum(conic);
                    object cv = IsSolveVar(s.ConicCell);
                    if (cv is bool && (bool)cv) row["圆锥系数是变量"] = true;
                    string cs = GetSolveStr(s.ConicCell);
                    if (cs != "" && cs != "Fixed" && cs != "Variable") row["圆锥求解"] = cs;
                }
                catch { }
                try
                {
                    string coat = s.Coating ?? "";
                    if (!string.IsNullOrWhiteSpace(coat)) row["膜层"] = coat;
                }
                catch { }

                // For non-Standard surfaces (EvenAspheric, CoordinateBreak, OddAsphere, Paraxial, Tilted, etc.),
                // read Par1..Par8 (value + variable status + column header) so nothing is invisible!
                if (stype != "Standard")
                {
                    var extra = new Dictionary<string, object>();
                    SurfaceColumn[] parCols = new[] {
                        SurfaceColumn.Par1, SurfaceColumn.Par2, SurfaceColumn.Par3, SurfaceColumn.Par4,
                        SurfaceColumn.Par5, SurfaceColumn.Par6, SurfaceColumn.Par7, SurfaceColumn.Par8
                    };
                    for (int k = 0; k < parCols.Length; k++)
                    {
                        try
                        {
                            IEditorCell cell = s.GetSurfaceCell(parCols[k]);
                            if (cell == null || !cell.IsActive) continue;
                            double val = cell.DoubleValue;
                            string sv = GetSolveStr(cell);
                            if (Math.Abs(val) > 1e-18 || sv != "Fixed")
                            {
                                string label = "Par" + (k + 1);
                                try
                                {
                                    string hdr = cell.Header;
                                    if (!string.IsNullOrWhiteSpace(hdr)) label = "Par" + (k + 1) + "(" + hdr.Trim() + ")";
                                }
                                catch { }
                                extra[label] = sv == "Variable" ? (object)(val.ToString("G6", CultureInfo.InvariantCulture) + " [V]") : val;
                            }
                        }
                        catch { }
                    }
                    if (extra.Count > 0) row["扩展参数"] = extra;
                }

                rows.Add(row);
            }

            ISDApertureData ap = oss.SystemData.Aperture;
            var result = new Dictionary<string, object>
            {
                { "面数", nSurf },
                { "面参数", rows },
                { "系统孔径", new Dictionary<string, object>
                    {
                        { "类型", ap.ApertureType.ToString() },
                        { "值", ap.ApertureValue }
                    }
                }
            };

            try
            {
                IFields flds = oss.SystemData.Fields;
                try { result["视场类型"] = flds.GetFieldType().ToString(); } catch { }
                var fields = new List<Dictionary<string, object>>();
                for (int n = 1; n <= flds.NumberOfFields; n++)
                {
                    IField f = flds.GetField(n);
                    fields.Add(new Dictionary<string, object>
                    {
                        { "视场号", n },
                        { "X", f.X },
                        { "Y", f.Y },
                        { "权重", f.Weight }
                    });
                }
                result["视场"] = fields;
            }
            catch { }

            try
            {
                IWavelengths wls = oss.SystemData.Wavelengths;
                var wlist = new List<Dictionary<string, object>>();
                for (int n = 1; n <= wls.NumberOfWavelengths; n++)
                {
                    IWavelength w = wls.GetWavelength(n);
                    var wdict = new Dictionary<string, object>
                    {
                        { "波长号", n },
                        { "波长_um", w.Wavelength },
                        { "权重", w.Weight }
                    };
                    try { if (w.IsPrimary) wdict["主波长"] = true; } catch { }
                    wlist.Add(wdict);
                }
                result["波长"] = wlist;
            }
            catch { }

            return result;
        }

        private static string TryExtractAnalysisText(IA_ a)
        {
            string tmp = Path.Combine(Path.GetTempPath(), "zbr_" + Guid.NewGuid().ToString("N") + ".txt");
            try
            {
                a.GetResults().GetTextFile(tmp);
                if (!File.Exists(tmp)) return "";
                byte[] raw = File.ReadAllBytes(tmp);
                if (raw.Length >= 2 && raw[0] == 0xFF && raw[1] == 0xFE)
                    return Encoding.Unicode.GetString(raw, 2, raw.Length - 2);
                if (raw.Length >= 2 && raw[0] == 0xFE && raw[1] == 0xFF)
                    return Encoding.BigEndianUnicode.GetString(raw, 2, raw.Length - 2);
                string text = ResolveTxtEncoding().GetString(raw);
                if (text.Length > 0 && text[0] == '\uFEFF')
                    text = text.Substring(1);
                return text;
            }
            catch
            {
                return "";
            }
            finally
            {
                try { if (File.Exists(tmp)) File.Delete(tmp); } catch { }
            }
        }

        private static string RunAnalysisText(IOpticalSystem oss, AnalysisIDM aid, bool keepOpen)
        {
            IA_ a = keepOpen
                ? oss.Analyses.New_Analysis(aid)
                : oss.Analyses.New_Analysis_SettingsFirst(aid);
            try
            {
                a.ApplyAndWaitForCompletion();
                return TryExtractAnalysisText(a);
            }
            finally
            {
                if (!keepOpen)
                {
                    try { a.Close(); } catch { }
                }
            }
        }

        private static string RunAnalysisText(IOpticalSystem oss, AnalysisIDM aid)
        {
            return RunAnalysisText(oss, aid, false);
        }

        private static Dictionary<string, object> RunAnalysisRawCore(IOpticalSystem oss, string name, bool keepOpen)
        {
            AnalysisIDM aid = (AnalysisIDM)Enum.Parse(typeof(AnalysisIDM), name, true);
            string text = RunAnalysisText(oss, aid, keepOpen);
            return new Dictionary<string, object>
            {
                { "analysis", aid.ToString() },
                { "kept_open", keepOpen },
                { "text", text }
            };
        }

        private static List<Dictionary<string, object>> SnapshotOpenAnalyses(IOpticalSystem oss)
        {
            var list = new List<Dictionary<string, object>>();
            try
            {
                int count = oss.Analyses.NumberOfAnalyses;
                for (int i = 1; i <= count; i++)
                {
                    try
                    {
                        IA_ a = oss.Analyses.Get_AnalysisAtIndex(i);
                        if (a == null) continue;
                        string t = "";
                        try { t = a.Title ?? ""; } catch { }
                        string kind = "";
                        try { kind = a.AnalysisType.ToString(); } catch { }
                        list.Add(new Dictionary<string, object>
                        {
                            { "index", i },
                            { "analysis", kind },
                            { "title", string.IsNullOrWhiteSpace(t) ? kind : t.Trim() }
                        });
                    }
                    catch { }
                }
            }
            catch { }
            return list;
        }

        private static Dictionary<string, object> OpenAnalysisCore(IOpticalSystem oss, string name, bool forceNew)
        {
            AnalysisIDM aid = (AnalysisIDM)Enum.Parse(typeof(AnalysisIDM), name, true);
            IA_ target = null;
            bool reused = false;

            // Default behavior: ALWAYS reuse an already-open analysis window of the same type
            // unless forceNew == true is explicitly requested.
            if (!forceNew)
            {
                try
                {
                    int count = oss.Analyses.NumberOfAnalyses;
                    for (int i = 1; i <= count; i++)
                    {
                        IA_ existing = null;
                        try { existing = oss.Analyses.Get_AnalysisAtIndex(i); } catch { }
                        if (existing != null)
                        {
                            try
                            {
                                if (existing.AnalysisType == aid)
                                {
                                    target = existing;
                                    reused = true;
                                    break;
                                }
                            }
                            catch { }
                        }
                    }
                }
                catch { }
            }

            if (target == null)
            {
                target = oss.Analyses.New_Analysis(aid);
                if (target == null)
                {
                    throw new InvalidOperationException("OpticStudio 无法打开分析窗口: " + aid.ToString());
                }
            }

            // Compute/refresh and intentionally DO NOT call target.Close() so the window stays visible!
            target.ApplyAndWaitForCompletion();

            string title = aid.ToString();
            try
            {
                if (!string.IsNullOrWhiteSpace(target.Title))
                    title = target.Title.Trim();
            }
            catch { }

            string text = TryExtractAnalysisText(target);
            int openCount = 0;
            try { openCount = oss.Analyses.NumberOfAnalyses; } catch { }
            return new Dictionary<string, object>
            {
                { "analysis", aid.ToString() },
                { "title", title },
                { "reused", reused },
                { "kept_open", true },
                { "open_count", openCount },
                { "text", text }
            };
        }

        private static Dictionary<string, object> CloseAnalysisCore(IOpticalSystem oss, string name, bool closeAll)
        {
            var closed = new List<string>();
            int totalBefore = 0;
            try { totalBefore = oss.Analyses.NumberOfAnalyses; } catch { }

            if (closeAll || string.IsNullOrWhiteSpace(name))
            {
                // Iterate backwards (1-based index in ZOS-API) so closing never shifts lower indices
                for (int i = totalBefore; i >= 1; i--)
                {
                    try
                    {
                        IA_ a = oss.Analyses.Get_AnalysisAtIndex(i);
                        string label = "#" + i;
                        if (a != null)
                        {
                            try
                            {
                                string title = a.Title;
                                label = string.IsNullOrWhiteSpace(title) ? a.AnalysisType.ToString() : title.Trim();
                            }
                            catch { }
                        }
                        bool ok = false;
                        try { ok = oss.Analyses.CloseAnalysis(i); } catch { }
                        if (!ok && a != null)
                        {
                            try { a.Close(); ok = true; } catch { }
                        }
                        if (ok) closed.Add(label);
                    }
                    catch { }
                }
            }
            else
            {
                AnalysisIDM aid = (AnalysisIDM)Enum.Parse(typeof(AnalysisIDM), name, true);
                for (int i = totalBefore; i >= 1; i--)
                {
                    try
                    {
                        IA_ a = oss.Analyses.Get_AnalysisAtIndex(i);
                        if (a == null) continue;
                        if (a.AnalysisType != aid) continue;
                        string label = aid.ToString();
                        try
                        {
                            if (!string.IsNullOrWhiteSpace(a.Title))
                                label = a.Title.Trim();
                        }
                        catch { }
                        bool ok = false;
                        try { ok = oss.Analyses.CloseAnalysis(i); } catch { }
                        if (!ok)
                        {
                            try { a.Close(); ok = true; } catch { }
                        }
                        if (ok) closed.Add(label);
                    }
                    catch { }
                }
            }

            var remaining = SnapshotOpenAnalyses(oss);
            return new Dictionary<string, object>
            {
                { "closed_count", closed.Count },
                { "closed", closed },
                { "remaining_count", remaining.Count },
                { "remaining_windows", remaining }
            };
        }

        private static List<IMFERow> RealOperands(IOpticalSystem oss)
        {
            IMeritFunctionEditor mfe = oss.MFE;
            var list = new List<IMFERow>();
            int n = mfe.NumberOfOperands;
            for (int i = 1; i <= n; i++)
            {
                IMFERow r = mfe.GetOperandAt(i);
                if (r.Type.ToString() != "BLNK")
                    list.Add(r);
            }
            return list;
        }

        private static Dictionary<string, object> ReadMeritCore(IOpticalSystem oss)
        {
            double merit = oss.MFE.CalculateMeritFunction();
            var rows = new List<Dictionary<string, object>>();
            foreach (IMFERow r in RealOperands(oss))
            {
                rows.Add(new Dictionary<string, object>
                {
                    { "行", r.OperandNumber },
                    { "操作数", r.Type.ToString() },
                    { "目标", SanitizeNum(r.Target) },
                    { "权重", SanitizeNum(r.Weight) },
                    { "当前值", SanitizeNum(r.Value) },
                    { "对评价函数的贡献", SanitizeNum(r.Contribution) }
                });
            }

            int nvar = 0;
            for (int i = 0; i < oss.LDE.NumberOfSurfaces; i++)
            {
                ILDERow s = oss.LDE.GetSurfaceAt(i);
                bool rv = false, tv = false, cv = false;
                try { rv = s.RadiusCell.Solve.ToString().Trim() == "Variable"; } catch { }
                try { tv = s.ThicknessCell.Solve.ToString().Trim() == "Variable"; } catch { }
                try { cv = s.ConicCell.Solve.ToString().Trim() == "Variable"; } catch { }
                if (rv) nvar++;
                if (tv) nvar++;
                if (cv) nvar++;
            }

            return new Dictionary<string, object>
            {
                { "评价函数值", SanitizeNum(merit) },
                { "操作数", rows },
                { "变量格数", nvar },
                { "说明", rows.Count == 0 ? "评价函数值越小越好;操作数是空的说明还没建评价函数(优化向导)" : "" }
            };
        }

        private static object EncodeOpticDouble(double v)
        {
            if (double.IsPositiveInfinity(v)) return "Inf";
            if (double.IsNegativeInfinity(v)) return "-Inf";
            if (double.IsNaN(v)) return 0.0;
            return v;
        }

        private static double DecodeOpticDouble(object val, bool isRadius)
        {
            if (val == null) return isRadius ? double.PositiveInfinity : 0.0;
            if (val is string)
            {
                string s = ((string)val).Trim();
                if (s == "Inf" || s.Equals("Infinity", StringComparison.OrdinalIgnoreCase)) return double.PositiveInfinity;
                if (s == "-Inf" || s.Equals("-Infinity", StringComparison.OrdinalIgnoreCase)) return double.NegativeInfinity;
                double parsed;
                if (double.TryParse(s, NumberStyles.Float, CultureInfo.InvariantCulture, out parsed))
                    return (isRadius && parsed == 0.0) ? double.PositiveInfinity : parsed;
                return isRadius ? double.PositiveInfinity : 0.0;
            }
            double num = Convert.ToDouble(val, CultureInfo.InvariantCulture);
            return (isRadius && num == 0.0) ? double.PositiveInfinity : num;
        }

        private static void RestoreCellSolve(IEditorCell cell, string solveStr)
        {
            if (cell == null || string.IsNullOrEmpty(solveStr)) return;
            try
            {
                if (solveStr == "Variable")
                {
                    cell.MakeSolveVariable();
                }
                else if (solveStr == "Fixed")
                {
                    cell.MakeSolveFixed();
                }
                else if (solveStr == "MarginalRayHeight")
                {
                    ISolveData sd = cell.CreateSolveType(SolveType.MarginalRayHeight);
                    cell.SetSolveData(sd);
                }
                else if (solveStr == "MaterialSubstitute")
                {
                    ISolveData sd = cell.CreateSolveType(SolveType.MaterialSubstitute);
                    cell.SetSolveData(sd);
                }
                else if (solveStr == "Automatic")
                {
                    ISolveData sd = cell.CreateSolveType(SolveType.Automatic);
                    cell.SetSolveData(sd);
                }
            }
            catch { }
        }

        /// Capture complete system state (LDE + Aperture + Fields + Wavelengths + MFE)
        /// purely via ZOS-API WITHOUT calling SaveAs(), so OpticStudio's Recent Files list
        /// and active SystemFile path are NEVER polluted or hijacked!
        private static Dictionary<string, object> CaptureSnapshotCore(IOpticalSystem oss)
        {
            ILensDataEditor lde = oss.LDE;
            int nSurf = lde.NumberOfSurfaces;
            var surfaces = new List<Dictionary<string, object>>();

            for (int i = 0; i < nSurf; i++)
            {
                ILDERow s = lde.GetSurfaceAt(i);
                var row = new Dictionary<string, object>();
                row["type"] = s.Type.ToString();
                row["is_stop"] = s.IsStop;
                try { row["comment"] = s.Comment ?? ""; } catch { row["comment"] = ""; }
                try { row["radius"] = EncodeOpticDouble(s.Radius); } catch { row["radius"] = "Inf"; }
                row["radius_solve"] = GetSolveStr(s.RadiusCell);
                try { row["thickness"] = EncodeOpticDouble(s.Thickness); } catch { row["thickness"] = 0.0; }
                row["thickness_solve"] = GetSolveStr(s.ThicknessCell);
                try { row["material"] = s.Material ?? ""; } catch { row["material"] = ""; }
                row["material_solve"] = GetSolveStr(s.MaterialCell);
                try { row["conic"] = EncodeOpticDouble(s.Conic); } catch { row["conic"] = 0.0; }
                row["conic_solve"] = GetSolveStr(s.ConicCell);
                try
                {
                    string sdSolve = GetSolveStr(s.SemiDiameterCell);
                    row["semi_solve"] = sdSolve;
                    if (sdSolve == "Fixed") row["semi"] = EncodeOpticDouble(s.SemiDiameter);
                }
                catch { }
                try
                {
                    string msdSolve = GetSolveStr(s.MechanicalSemiDiameterCell);
                    row["mech_semi_solve"] = msdSolve;
                    if (msdSolve == "Fixed") row["mech_semi"] = EncodeOpticDouble(s.MechanicalSemiDiameter);
                }
                catch { }
                try { row["coating"] = s.Coating ?? ""; } catch { row["coating"] = ""; }

                var pars = new List<Dictionary<string, object>>();
                for (int k = 0; k <= 12; k++)
                {
                    try
                    {
                        IEditorCell cell = s.GetSurfaceCell(ParIndexToColumn(k));
                        if (cell == null || !cell.IsActive) continue;
                        double val = cell.DoubleValue;
                        string sv = GetSolveStr(cell);
                        if (Math.Abs(val) > 1e-18 || sv != "Fixed")
                        {
                            pars.Add(new Dictionary<string, object>
                            {
                                { "idx", k },
                                { "val", EncodeOpticDouble(val) },
                                { "solve", sv }
                            });
                        }
                    }
                    catch { }
                }
                if (pars.Count > 0) row["pars"] = pars;
                surfaces.Add(row);
            }

            var fields = new List<Dictionary<string, object>>();
            string fieldType = "Angle";
            try
            {
                IFields flds = oss.SystemData.Fields;
                fieldType = flds.GetFieldType().ToString();
                for (int n = 1; n <= flds.NumberOfFields; n++)
                {
                    IField f = flds.GetField(n);
                    fields.Add(new Dictionary<string, object>
                    {
                        { "x", f.X },
                        { "y", f.Y },
                        { "w", f.Weight }
                    });
                }
            }
            catch { }

            var wavelengths = new List<Dictionary<string, object>>();
            try
            {
                IWavelengths wls = oss.SystemData.Wavelengths;
                for (int n = 1; n <= wls.NumberOfWavelengths; n++)
                {
                    IWavelength w = wls.GetWavelength(n);
                    wavelengths.Add(new Dictionary<string, object>
                    {
                        { "wl", w.Wavelength },
                        { "w", w.Weight },
                        { "primary", w.IsPrimary }
                    });
                }
            }
            catch { }

            var mfeOps = new List<Dictionary<string, object>>();
            try
            {
                IMeritFunctionEditor mfe = oss.MFE;
                MeritColumn[] paramCols = new[] {
                    MeritColumn.Param1, MeritColumn.Param2, MeritColumn.Param3, MeritColumn.Param4,
                    MeritColumn.Param5, MeritColumn.Param6, MeritColumn.Param7, MeritColumn.Param8
                };
                int nOps = Math.Min(mfe.NumberOfOperands, 300);
                for (int i = 1; i <= nOps; i++)
                {
                    IMFERow r = mfe.GetOperandAt(i);
                    var op = new Dictionary<string, object>
                    {
                        { "type", r.Type.ToString() },
                        { "target", EncodeOpticDouble(r.Target) },
                        { "weight", EncodeOpticDouble(r.Weight) }
                    };
                    var ps = new List<Dictionary<string, object>>();
                    for (int k = 0; k < paramCols.Length; k++)
                    {
                        try
                        {
                            IEditorCell c = r.GetOperandCell(paramCols[k]);
                            if (c == null || !c.IsActive) continue;
                            string dt = c.DataType.ToString();
                            if (dt == "Integer")
                            {
                                if (c.IntegerValue != 0)
                                    ps.Add(new Dictionary<string, object> { { "k", k }, { "dt", "I" }, { "v", c.IntegerValue } });
                            }
                            else if (dt == "Double")
                            {
                                if (Math.Abs(c.DoubleValue) > 1e-18)
                                    ps.Add(new Dictionary<string, object> { { "k", k }, { "dt", "D" }, { "v", EncodeOpticDouble(c.DoubleValue) } });
                            }
                            else if (!string.IsNullOrEmpty(c.Value))
                            {
                                ps.Add(new Dictionary<string, object> { { "k", k }, { "dt", "S" }, { "v", c.Value } });
                            }
                        }
                        catch { }
                    }
                    if (ps.Count > 0) op["p"] = ps;
                    mfeOps.Add(op);
                }
            }
            catch { }

            return new Dictionary<string, object>
            {
                { "aperture_type", oss.SystemData.Aperture.ApertureType.ToString() },
                { "aperture_value", oss.SystemData.Aperture.ApertureValue },
                { "field_type", fieldType },
                { "fields", fields },
                { "wavelengths", wavelengths },
                { "surfaces", surfaces },
                { "mfe", mfeOps }
            };
        }

        private static Dictionary<string, object> RestoreSnapshotCore(IOpticalSystem oss, Dictionary<string, object> snap)
        {
            if (snap == null || !snap.ContainsKey("surfaces"))
                throw new ArgumentException("无效的快照数据");

            IList surfList = GetList(snap, "surfaces");
            int targetN = surfList.Count;
            if (targetN < 2) throw new ArgumentException("快照面数异常(<2)");

            ILensDataEditor lde = oss.LDE;
            while (lde.NumberOfSurfaces < targetN)
                lde.InsertNewSurfaceAt(lde.NumberOfSurfaces - 1);
            while (lde.NumberOfSurfaces > targetN)
                lde.RemoveSurfaceAt(lde.NumberOfSurfaces - 2);

            for (int i = 0; i < targetN; i++)
            {
                var row = surfList[i] as Dictionary<string, object>;
                if (row == null) continue;
                ILDERow s = lde.GetSurfaceAt(i);
                bool isIma = (i == targetN - 1);

                // Reset solves to Fixed before writing numeric values
                try { s.RadiusCell.MakeSolveFixed(); } catch { }
                try { if (!isIma) s.ThicknessCell.MakeSolveFixed(); } catch { }
                try { if (!isIma) s.MaterialCell.MakeSolveFixed(); } catch { }
                try { s.ConicCell.MakeSolveFixed(); } catch { }

                string wantType = GetStr(row, "type", "Standard");
                try
                {
                    if (s.Type.ToString() != wantType)
                    {
                        SurfaceType st = ParseSurfaceType(wantType);
                        s.ChangeType(s.GetSurfaceTypeSettings(st));
                    }
                }
                catch { }

                if (GetBool(row, "is_stop", false))
                {
                    try { s.IsStop = true; } catch { }
                }
                try { s.Comment = GetStr(row, "comment", ""); } catch { }
                try { s.Radius = DecodeOpticDouble(row.ContainsKey("radius") ? row["radius"] : "Inf", true); } catch { }
                if (!isIma)
                {
                    try { s.Thickness = DecodeOpticDouble(row.ContainsKey("thickness") ? row["thickness"] : 0.0, false); } catch { }
                    try { s.Material = GetStr(row, "material", ""); } catch { }
                }
                try { s.Conic = DecodeOpticDouble(row.ContainsKey("conic") ? row["conic"] : 0.0, false); } catch { }
                try { s.Coating = GetStr(row, "coating", ""); } catch { }

                string sdSolve = GetStr(row, "semi_solve", "Automatic");
                if (sdSolve == "Fixed" && row.ContainsKey("semi"))
                {
                    try { s.SemiDiameter = DecodeOpticDouble(row["semi"], false); } catch { }
                }
                else
                {
                    RestoreCellSolve(s.SemiDiameterCell, "Automatic");
                }

                string msdSolve = GetStr(row, "mech_semi_solve", "Automatic");
                if (msdSolve == "Fixed" && row.ContainsKey("mech_semi"))
                {
                    try { s.MechanicalSemiDiameter = DecodeOpticDouble(row["mech_semi"], false); } catch { }
                }
                else
                {
                    RestoreCellSolve(s.MechanicalSemiDiameterCell, "Automatic");
                }

                // Clear active Par0..Par12 then apply saved values
                for (int k = 0; k <= 12; k++)
                {
                    try
                    {
                        IEditorCell cell = s.GetSurfaceCell(ParIndexToColumn(k));
                        if (cell != null && cell.IsActive)
                        {
                            cell.MakeSolveFixed();
                            cell.DoubleValue = 0.0;
                        }
                    }
                    catch { }
                }
                foreach (object pObj in GetList(row, "pars"))
                {
                    var pd = pObj as Dictionary<string, object>;
                    if (pd == null) continue;
                    int k = Convert.ToInt32(pd["idx"], CultureInfo.InvariantCulture);
                    try
                    {
                        IEditorCell cell = s.GetSurfaceCell(ParIndexToColumn(k));
                        if (cell == null || !cell.IsActive) continue;
                        cell.DoubleValue = DecodeOpticDouble(pd["val"], false);
                        RestoreCellSolve(cell, GetStr(pd, "solve", "Fixed"));
                    }
                    catch { }
                }

                // Re-apply cell solves last
                RestoreCellSolve(s.RadiusCell, GetStr(row, "radius_solve", "Fixed"));
                if (!isIma)
                {
                    RestoreCellSolve(s.ThicknessCell, GetStr(row, "thickness_solve", "Fixed"));
                    RestoreCellSolve(s.MaterialCell, GetStr(row, "material_solve", "Fixed"));
                }
                RestoreCellSolve(s.ConicCell, GetStr(row, "conic_solve", "Fixed"));
            }

            // Restore Aperture
            try
            {
                string apType = GetStr(snap, "aperture_type", "");
                if (!string.IsNullOrEmpty(apType))
                    oss.SystemData.Aperture.ApertureType = ParseApertureType(apType);
                if (snap.ContainsKey("aperture_value") && snap["aperture_value"] != null)
                    oss.SystemData.Aperture.ApertureValue = Convert.ToDouble(snap["aperture_value"], CultureInfo.InvariantCulture);
            }
            catch { }

            // Restore Fields
            try
            {
                IFields flds = oss.SystemData.Fields;
                string ft = GetStr(snap, "field_type", "");
                if (!string.IsNullOrEmpty(ft)) flds.SetFieldType(ParseFieldType(ft));
                IList fl = GetList(snap, "fields");
                if (fl.Count > 0)
                {
                    while (flds.NumberOfFields > 1) flds.RemoveField(flds.NumberOfFields);
                    var f0 = fl[0] as Dictionary<string, object>;
                    if (f0 != null)
                    {
                        IField first = flds.GetField(1);
                        first.X = Convert.ToDouble(f0["x"], CultureInfo.InvariantCulture);
                        first.Y = Convert.ToDouble(f0["y"], CultureInfo.InvariantCulture);
                        first.Weight = Convert.ToDouble(f0["w"], CultureInfo.InvariantCulture);
                    }
                    for (int i = 1; i < fl.Count; i++)
                    {
                        var fd = fl[i] as Dictionary<string, object>;
                        if (fd == null) continue;
                        flds.AddField(
                            Convert.ToDouble(fd["x"], CultureInfo.InvariantCulture),
                            Convert.ToDouble(fd["y"], CultureInfo.InvariantCulture),
                            Convert.ToDouble(fd["w"], CultureInfo.InvariantCulture));
                    }
                }
            }
            catch { }

            // Restore Wavelengths
            try
            {
                IWavelengths wls = oss.SystemData.Wavelengths;
                IList wlList = GetList(snap, "wavelengths");
                if (wlList.Count > 0)
                {
                    while (wls.NumberOfWavelengths > 1) wls.RemoveWavelength(wls.NumberOfWavelengths);
                    int primaryIdx = 1;
                    var w0 = wlList[0] as Dictionary<string, object>;
                    if (w0 != null)
                    {
                        IWavelength first = wls.GetWavelength(1);
                        first.Wavelength = Convert.ToDouble(w0["wl"], CultureInfo.InvariantCulture);
                        first.Weight = Convert.ToDouble(w0["w"], CultureInfo.InvariantCulture);
                        if (GetBool(w0, "primary", false)) primaryIdx = 1;
                    }
                    for (int i = 1; i < wlList.Count; i++)
                    {
                        var wd = wlList[i] as Dictionary<string, object>;
                        if (wd == null) continue;
                        wls.AddWavelength(
                            Convert.ToDouble(wd["wl"], CultureInfo.InvariantCulture),
                            Convert.ToDouble(wd["w"], CultureInfo.InvariantCulture));
                        if (GetBool(wd, "primary", false)) primaryIdx = i + 1;
                    }
                    try { wls.GetWavelength(primaryIdx).MakePrimary(); } catch { }
                }
            }
            catch { }

            // Restore MFE
            try
            {
                IMeritFunctionEditor mfe = oss.MFE;
                IList mfeList = GetList(snap, "mfe");
                if (mfe.NumberOfOperands > 0)
                    mfe.RemoveOperandsAt(1, mfe.NumberOfOperands);
                MeritColumn[] paramCols = new[] {
                    MeritColumn.Param1, MeritColumn.Param2, MeritColumn.Param3, MeritColumn.Param4,
                    MeritColumn.Param5, MeritColumn.Param6, MeritColumn.Param7, MeritColumn.Param8
                };
                for (int i = 0; i < mfeList.Count; i++)
                {
                    var op = mfeList[i] as Dictionary<string, object>;
                    if (op == null) continue;
                    IMFERow r = (i == 0 && mfe.NumberOfOperands >= 1) ? mfe.GetOperandAt(1) : mfe.AddOperand();
                    string tname = GetStr(op, "type", "BLNK");
                    try
                    {
                        MeritOperandType mt = (MeritOperandType)Enum.Parse(typeof(MeritOperandType), tname, true);
                        r.ChangeType(mt);
                    }
                    catch { continue; }
                    try { r.Target = DecodeOpticDouble(op["target"], false); } catch { }
                    try { r.Weight = DecodeOpticDouble(op["weight"], false); } catch { }
                    foreach (object po in GetList(op, "p"))
                    {
                        var pd = po as Dictionary<string, object>;
                        if (pd == null) continue;
                        int k = Convert.ToInt32(pd["k"], CultureInfo.InvariantCulture);
                        if (k < 0 || k >= paramCols.Length) continue;
                        string dt = GetStr(pd, "dt", "");
                        try
                        {
                            IEditorCell c = r.GetOperandCell(paramCols[k]);
                            if (c == null || !c.IsActive) continue;
                            if (dt == "I") c.IntegerValue = Convert.ToInt32(pd["v"], CultureInfo.InvariantCulture);
                            else if (dt == "D") c.DoubleValue = DecodeOpticDouble(pd["v"], false);
                            else if (dt == "S") c.Value = Convert.ToString(pd["v"], CultureInfo.InvariantCulture) ?? "";
                        }
                        catch { }
                    }
                }
            }
            catch { }

            return new Dictionary<string, object>
            {
                { "restored", true },
                { "现在", ReadLdeCore(oss) }
            };
        }

        private static Dictionary<string, object> BackupCore(IOpticalSystem oss, string path)
        {
            string dir = Path.GetDirectoryName(path);
            if (!string.IsNullOrEmpty(dir)) Directory.CreateDirectory(dir);
            oss.SaveAs(path);
            return new Dictionary<string, object> { { "saved", path } };
        }

        private static Dictionary<string, object> LoadCore(IOpticalSystem oss, string path)
        {
            oss.LoadFile(path, false);
            return new Dictionary<string, object>
            {
                { "loaded", path },
                { "现在", ReadLdeCore(oss) }
            };
        }

        private static SurfaceType ParseSurfaceType(string raw)
        {
            string s = (raw ?? "").Trim();
            string low = s.ToLowerInvariant();
            if (low == "standard" || s.Contains("标准")) return SurfaceType.Standard;
            if (low == "evenaspheric" || low == "evenasphere" || s.Contains("偶次非球面")) return SurfaceType.EvenAspheric;
            if (low == "oddasphere" || s.Contains("奇次非球面")) return SurfaceType.OddAsphere;
            if (low == "coordinatebreak" || low == "cb" || s.Contains("坐标间断")) return SurfaceType.CoordinateBreak;
            if (low == "paraxial" || s.Contains("近轴")) return SurfaceType.Paraxial;
            if (low == "tilted" || s.Contains("倾斜")) return SurfaceType.Tilted;
            if (low == "toroidal" || s.Contains("环曲面")) return SurfaceType.Toroidal;
            if (low == "biconic" || s.Contains("双锥")) return SurfaceType.Biconic;
            if (low == "zernikestandardsag" || s.Contains("泽尼克")) return SurfaceType.ZernikeStandardSag;
            return (SurfaceType)Enum.Parse(typeof(SurfaceType), s, true);
        }

        private static ZemaxApertureType ParseApertureType(string raw)
        {
            string s = (raw ?? "").Trim();
            string low = s.ToLowerInvariant();
            if (low == "entrancepupildiameter" || low == "epd" || s.Contains("入瞳")) return ZemaxApertureType.EntrancePupilDiameter;
            if (low == "imagespacefnum" || low == "fno" || s.Contains("像空间") || s.Contains("f数") || s.Contains("F数")) return ZemaxApertureType.ImageSpaceFNum;
            if (low == "objectspacena" || low == "na" || s.Contains("物空间")) return ZemaxApertureType.ObjectSpaceNA;
            if (low == "floatbystopsize" || s.Contains("光阑") || s.Contains("浮动")) return ZemaxApertureType.FloatByStopSize;
            if (low == "paraxialworkingfnum" || s.Contains("近轴工作")) return ZemaxApertureType.ParaxialWorkingFNum;
            if (low == "objectconeangle" || s.Contains("物方锥角")) return ZemaxApertureType.ObjectConeAngle;
            return (ZemaxApertureType)Enum.Parse(typeof(ZemaxApertureType), s, true);
        }

        private static FieldType ParseFieldType(string raw)
        {
            string s = (raw ?? "").Trim();
            string low = s.ToLowerInvariant();
            if (low == "angle" || s.Contains("角")) return FieldType.Angle;
            if (low == "objectheight" || s.Contains("物高")) return FieldType.ObjectHeight;
            if (low == "paraxialimageheight" || s.Contains("近轴像高")) return FieldType.ParaxialImageHeight;
            if (low == "realimageheight" || s.Contains("实际像高")) return FieldType.RealImageHeight;
            return (FieldType)Enum.Parse(typeof(FieldType), s, true);
        }

        private static SurfaceColumn ParIndexToColumn(int idx)
        {
            switch (idx)
            {
                case 0: return SurfaceColumn.Par0;
                case 1: return SurfaceColumn.Par1;
                case 2: return SurfaceColumn.Par2;
                case 3: return SurfaceColumn.Par3;
                case 4: return SurfaceColumn.Par4;
                case 5: return SurfaceColumn.Par5;
                case 6: return SurfaceColumn.Par6;
                case 7: return SurfaceColumn.Par7;
                case 8: return SurfaceColumn.Par8;
                case 9: return SurfaceColumn.Par9;
                case 10: return SurfaceColumn.Par10;
                case 11: return SurfaceColumn.Par11;
                case 12: return SurfaceColumn.Par12;
                default: throw new ArgumentOutOfRangeException("Par index must be 0..12");
            }
        }

        private static Dictionary<string, object> EditZemaxCore(IOpticalSystem oss, Dictionary<string, object> p)
        {
            // Capture lossless in-memory snapshot BEFORE editing (never calls SaveAs, never pollutes Recent Files!)
            Dictionary<string, object> preSnapshot = GetBool(p, "capture_snapshot", false)
                ? CaptureSnapshotCore(oss)
                : null;

            var sysd = new Dictionary<string, object>();
            var inserted = new List<int>();
            foreach (object item in GetList(p, "insert"))
            {
                int n = Convert.ToInt32(item, CultureInfo.InvariantCulture);
                int curCount = oss.LDE.NumberOfSurfaces;
                if (n <= 0 || n >= curCount)
                {
                    throw new InvalidOperationException(
                        string.Format(
                            CultureInfo.InvariantCulture,
                            "插入面序号 {0} 越界(当前共 {1} 个面, 0=物面, {2}=像面)。要在像面之前插面请填 {2}。",
                            n, curCount, curCount - 1));
                }
                ILDERow added = oss.LDE.InsertNewSurfaceAt(n);
                if (added == null)
                {
                    throw new InvalidOperationException("无法在第 " + n + " 面位置插入新面。");
                }
                inserted.Add(n);
            }
            if (inserted.Count > 0) sysd["插入面"] = inserted;

            var removed = new List<int>();
            foreach (object item in GetList(p, "remove"))
            {
                int n = Convert.ToInt32(item, CultureInfo.InvariantCulture);
                int curCount = oss.LDE.NumberOfSurfaces;
                if (n <= 0 || n >= curCount - 1)
                {
                    throw new InvalidOperationException(
                        string.Format(
                            CultureInfo.InvariantCulture,
                            "不能删除物面(0)或像面({0})。",
                            curCount - 1));
                }
                oss.LDE.RemoveSurfaceAt(n);
                removed.Add(n);
            }
            if (removed.Count > 0) sysd["删除面"] = removed;

            var edits = new List<Dictionary<string, object>>();
            int totalSurfs = oss.LDE.NumberOfSurfaces;
            int imaIdx = totalSurfs - 1;
            foreach (object item in GetList(p, "surfaces"))
            {
                var e = item as Dictionary<string, object>;
                if (e == null) continue;
                int n = Convert.ToInt32(e["面"], CultureInfo.InvariantCulture);
                if (n < 0 || n >= totalSurfs)
                {
                    throw new InvalidOperationException(
                        string.Format(
                            CultureInfo.InvariantCulture,
                            "面序号 {0} 不存在(当前范围 0..{1}, 其中 {1} 是像面 IMA)。",
                            n, imaIdx));
                }

                // Guardrail: never allow putting optical thickness / material / coordinate break onto the Image surface (IMA)!
                if (n == imaIdx)
                {
                    bool badThick = e.ContainsKey("厚度") && e["厚度"] != null && Math.Abs(ParseOpticDouble(e["厚度"], false)) > 1e-12;
                    bool badMat = e.ContainsKey("材料") && e["材料"] != null && !string.IsNullOrWhiteSpace(Convert.ToString(e["材料"], CultureInfo.InvariantCulture));
                    bool badType = e.ContainsKey("表面类型") && e["表面类型"] != null && ParseSurfaceType(Convert.ToString(e["表面类型"], CultureInfo.InvariantCulture)) != SurfaceType.Standard;
                    bool badThickSolve = (e.ContainsKey("厚度求解") && e["厚度求解"] != null) || (e.ContainsKey("厚度是变量") && e["厚度是变量"] != null && Convert.ToBoolean(e["厚度是变量"], CultureInfo.InvariantCulture));
                    if (badThick || badMat || badType || badThickSolve)
                    {
                        throw new InvalidOperationException(
                            string.Format(
                                CultureInfo.InvariantCulture,
                                "第 {0} 面是像面(IMA), 严禁给像面填厚度/材料/坐标间断! 若要新增元件请先用 插入面:[{0}] 在像面之前插面; 若要调后焦距请改像面前一面(第 {1} 面)的厚度。",
                                imaIdx, Math.Max(0, imaIdx - 1)));
                    }
                }

                ILDERow s = oss.LDE.GetSurfaceAt(n);
                var changes = new Dictionary<string, object>();

                // Surface type change FIRST so subsequent Par1..Par8 edits apply to the new type
                if (e.ContainsKey("表面类型") && e["表面类型"] != null)
                {
                    string before = s.Type.ToString();
                    SurfaceType targetType = ParseSurfaceType(Convert.ToString(e["表面类型"], CultureInfo.InvariantCulture));
                    ISurfaceTypeSettings settings = s.GetSurfaceTypeSettings(targetType);
                    s.ChangeType(settings);
                    changes["表面类型"] = before + " → " + s.Type.ToString();
                }
                if (e.ContainsKey("设光阑") && e["设光阑"] != null && Convert.ToBoolean(e["设光阑"], CultureInfo.InvariantCulture))
                {
                    s.IsStop = true;
                    changes["设光阑"] = "STOP";
                }
                if (e.ContainsKey("半径") && e["半径"] != null)
                {
                    double before = s.Radius;
                    s.Radius = ParseOpticDouble(e["半径"], true);
                    changes["半径"] = SanitizeDouble(before, true) + " → " + SanitizeDouble(s.Radius, true);
                }
                if (e.ContainsKey("厚度") && e["厚度"] != null)
                {
                    double before = s.Thickness;
                    s.Thickness = ParseOpticDouble(e["厚度"], false);
                    changes["厚度"] = SanitizeDouble(before, false) + " → " + SanitizeDouble(s.Thickness, false);
                }
                if (e.ContainsKey("材料") && e["材料"] != null)
                {
                    string before = s.Material;
                    s.Material = Convert.ToString(e["材料"], CultureInfo.InvariantCulture);
                    changes["材料"] = before + " → " + s.Material;
                }
                if (e.ContainsKey("圆锥系数") && e["圆锥系数"] != null)
                {
                    double before = s.Conic;
                    s.Conic = Convert.ToDouble(e["圆锥系数"], CultureInfo.InvariantCulture);
                    changes["圆锥系数"] = before + " → " + s.Conic;
                }
                if (e.ContainsKey("半口径") && e["半口径"] != null)
                {
                    double before = s.SemiDiameter;
                    s.SemiDiameter = Convert.ToDouble(e["半口径"], CultureInfo.InvariantCulture);
                    changes["半口径"] = before + " → " + s.SemiDiameter;
                }
                if (e.ContainsKey("机械半口径") && e["机械半口径"] != null)
                {
                    double before = s.MechanicalSemiDiameter;
                    s.MechanicalSemiDiameter = Convert.ToDouble(e["机械半口径"], CultureInfo.InvariantCulture);
                    changes["机械半口径"] = before + " → " + s.MechanicalSemiDiameter;
                }
                if (e.ContainsKey("膜层") && e["膜层"] != null)
                {
                    string before = s.Coating;
                    s.Coating = Convert.ToString(e["膜层"], CultureInfo.InvariantCulture);
                    changes["膜层"] = before + " → " + s.Coating;
                }
                if (e.ContainsKey("注释") && e["注释"] != null)
                {
                    string before = s.Comment;
                    s.Comment = Convert.ToString(e["注释"], CultureInfo.InvariantCulture);
                    changes["注释"] = before + " → " + s.Comment;
                }
                if (e.ContainsKey("半径是变量") && e["半径是变量"] != null)
                {
                    bool v = Convert.ToBoolean(e["半径是变量"], CultureInfo.InvariantCulture);
                    if (v) s.RadiusCell.MakeSolveVariable(); else s.RadiusCell.MakeSolveFixed();
                    changes["半径是变量"] = v ? "变量" : "固定";
                }
                if (e.ContainsKey("厚度是变量") && e["厚度是变量"] != null)
                {
                    bool v = Convert.ToBoolean(e["厚度是变量"], CultureInfo.InvariantCulture);
                    if (v) s.ThicknessCell.MakeSolveVariable(); else s.ThicknessCell.MakeSolveFixed();
                    changes["厚度是变量"] = v ? "变量" : "固定";
                }
                if (e.ContainsKey("圆锥系数是变量") && e["圆锥系数是变量"] != null)
                {
                    bool v = Convert.ToBoolean(e["圆锥系数是变量"], CultureInfo.InvariantCulture);
                    if (v) s.ConicCell.MakeSolveVariable(); else s.ConicCell.MakeSolveFixed();
                    changes["圆锥系数是变量"] = v ? "变量" : "固定";
                }
                if (e.ContainsKey("材料替代") && e["材料替代"] != null)
                {
                    bool sub = Convert.ToBoolean(e["材料替代"], CultureInfo.InvariantCulture);
                    if (sub)
                    {
                        ISolveData sd = s.MaterialCell.CreateSolveType(SolveType.MaterialSubstitute);
                        s.MaterialCell.SetSolveData(sd);
                        changes["材料替代"] = "开启玻璃替代(S)";
                    }
                    else
                    {
                        s.MaterialCell.MakeSolveFixed();
                        changes["材料替代"] = "固定";
                    }
                }
                if (e.ContainsKey("厚度求解") && e["厚度求解"] != null)
                {
                    string ts = Convert.ToString(e["厚度求解"], CultureInfo.InvariantCulture) ?? "";
                    if (ts.Contains("边缘光线") || ts.Equals("MarginalRayHeight", StringComparison.OrdinalIgnoreCase))
                    {
                        ISolveData sd = s.ThicknessCell.CreateSolveType(SolveType.MarginalRayHeight);
                        s.ThicknessCell.SetSolveData(sd);
                        changes["厚度求解"] = "MarginalRayHeight(近轴像面)";
                    }
                    else if (ts.Contains("固定") || ts.Equals("Fixed", StringComparison.OrdinalIgnoreCase))
                    {
                        s.ThicknessCell.MakeSolveFixed();
                        changes["厚度求解"] = "Fixed";
                    }
                }
                if (e.ContainsKey("扩展参数") && e["扩展参数"] is Dictionary<string, object>)
                {
                    var parDict = (Dictionary<string, object>)e["扩展参数"];
                    foreach (var kv in parDict)
                    {
                        string kClean = Regex.Replace(kv.Key, @"[^0-9]", "");
                        int pidx;
                        if (int.TryParse(kClean, out pidx) && pidx >= 0 && pidx <= 12 && kv.Value != null)
                        {
                            IEditorCell cell = s.GetSurfaceCell(ParIndexToColumn(pidx));
                            if (cell == null || !cell.IsActive) continue;
                            double before = cell.DoubleValue;
                            cell.DoubleValue = Convert.ToDouble(kv.Value, CultureInfo.InvariantCulture);
                            changes["Par" + pidx] = before + " → " + cell.DoubleValue;
                        }
                    }
                }
                if (e.ContainsKey("扩展参数变量") && e["扩展参数变量"] is IList)
                {
                    var vars = new List<string>();
                    foreach (object pidxObj in (IList)e["扩展参数变量"])
                    {
                        int pidx = Convert.ToInt32(pidxObj, CultureInfo.InvariantCulture);
                        if (pidx >= 0 && pidx <= 12)
                        {
                            s.GetSurfaceCell(ParIndexToColumn(pidx)).MakeSolveVariable();
                            vars.Add("Par" + pidx);
                        }
                    }
                    if (vars.Count > 0) changes["扩展参数变量"] = string.Join(",", vars);
                }

                edits.Add(new Dictionary<string, object> { { "面", n }, { "改动", changes } });
            }

            if (p.ContainsKey("aperture_type") && p["aperture_type"] != null)
            {
                string before = oss.SystemData.Aperture.ApertureType.ToString();
                oss.SystemData.Aperture.ApertureType = ParseApertureType(Convert.ToString(p["aperture_type"], CultureInfo.InvariantCulture));
                sysd["孔径类型"] = before + " → " + oss.SystemData.Aperture.ApertureType.ToString();
            }
            if (p.ContainsKey("aperture") && p["aperture"] != null)
            {
                double before = oss.SystemData.Aperture.ApertureValue;
                oss.SystemData.Aperture.ApertureValue = Convert.ToDouble(p["aperture"], CultureInfo.InvariantCulture);
                sysd["孔径值"] = before + " → " + oss.SystemData.Aperture.ApertureValue;
            }
            if (p.ContainsKey("field_type") && p["field_type"] != null)
            {
                string before = oss.SystemData.Fields.GetFieldType().ToString();
                oss.SystemData.Fields.SetFieldType(ParseFieldType(Convert.ToString(p["field_type"], CultureInfo.InvariantCulture)));
                sysd["视场类型"] = before + " → " + oss.SystemData.Fields.GetFieldType().ToString();
            }

            var addedWls = new List<double>();
            foreach (object item in GetList(p, "add_wavelengths"))
            {
                double wl = Convert.ToDouble(item, CultureInfo.InvariantCulture);
                oss.SystemData.Wavelengths.AddWavelength(wl, 1.0);
                addedWls.Add(wl);
            }
            if (addedWls.Count > 0) sysd["加波长"] = addedWls;

            var addedFields = new List<double>();
            foreach (object item in GetList(p, "add_fields"))
            {
                double y = Convert.ToDouble(item, CultureInfo.InvariantCulture);
                oss.SystemData.Fields.AddField(0.0, y, 1.0);
                addedFields.Add(y);
            }
            if (addedFields.Count > 0) sysd["加视场"] = addedFields;

            // Optional MFE operands addition (e.g. EFFL, TOTR, MNCT, AXCL, RSCE)
            var addedOps = new List<string>();
            foreach (object item in GetList(p, "add_merit_operands"))
            {
                var op = item as Dictionary<string, object>;
                if (op == null || !op.ContainsKey("类型") || op["类型"] == null) continue;
                string opName = Convert.ToString(op["类型"], CultureInfo.InvariantCulture).Trim();
                MeritOperandType mtype = (MeritOperandType)Enum.Parse(typeof(MeritOperandType), opName, true);
                IMFERow row = oss.MFE.InsertNewOperandAt(oss.MFE.NumberOfOperands + 1);
                row.ChangeType(mtype);
                if (op.ContainsKey("目标") && op["目标"] != null)
                    row.Target = Convert.ToDouble(op["目标"], CultureInfo.InvariantCulture);
                if (op.ContainsKey("权重") && op["权重"] != null)
                    row.Weight = Convert.ToDouble(op["权重"], CultureInfo.InvariantCulture);
                if (op.ContainsKey("参数1") && op["参数1"] != null)
                    row.GetCellAt(2).IntegerValue = Convert.ToInt32(op["参数1"], CultureInfo.InvariantCulture);
                if (op.ContainsKey("参数2") && op["参数2"] != null)
                    row.GetCellAt(3).IntegerValue = Convert.ToInt32(op["参数2"], CultureInfo.InvariantCulture);
                addedOps.Add(opName);
            }
            if (addedOps.Count > 0) sysd["新增评价操作数"] = addedOps;

            var resp = new Dictionary<string, object>
            {
                { "改动", edits },
                { "改完之后", ReadLdeCore(oss) }
            };
            if (sysd.Count > 0) resp["系统设置改动"] = sysd;
            if (preSnapshot != null) resp["pre_snapshot"] = preSnapshot;
            return resp;
        }

        private static double? TryGetCardinalEfl(IOpticalSystem oss)
        {
            try
            {
                string text = RunAnalysisText(oss, AnalysisIDM.CardinalPoints);
                if (text.Contains("基点计算错误") || text.Contains("Cardinal point calculation error"))
                    return null;
                foreach (string rawLine in text.Split(new[] { '\r', '\n' }, StringSplitOptions.RemoveEmptyEntries))
                {
                    string s = rawLine.TrimStart('\uFEFF', ' ');
                    if (s.StartsWith("Focal Length", StringComparison.Ordinal) || s.StartsWith("焦长", StringComparison.Ordinal))
                    {
                        int idx = rawLine.IndexOf(':');
                        string tail = idx >= 0 ? rawLine.Substring(idx + 1) : rawLine;
                        var matches = Regex.Matches(tail, @"-?\d+(?:\.\d+)?(?:[eE][-+]?\d+)?");
                        if (matches.Count >= 2)
                            return double.Parse(matches[1].Value, CultureInfo.InvariantCulture);
                        if (matches.Count == 1)
                            return double.Parse(matches[0].Value, CultureInfo.InvariantCulture);
                    }
                }
            }
            catch { }
            return null;
        }

        private static Dictionary<string, object> RunOptimizeCore(IOpticalSystem oss, Dictionary<string, object> p)
        {
            Dictionary<string, object> preSnapshot = GetBool(p, "capture_snapshot", false)
                ? CaptureSnapshotCore(oss)
                : null;

            var made = new List<object>();
            foreach (object item in GetList(p, "variables"))
            {
                var pair = item as IList;
                if (pair == null || pair.Count < 2)
                {
                    made.Add(new Dictionary<string, object> { { "错误", "变量要填 [面, 半径|厚度]" } });
                    continue;
                }
                int n = Convert.ToInt32(pair[0], CultureInfo.InvariantCulture);
                string kind = Convert.ToString(pair[1], CultureInfo.InvariantCulture) ?? "";
                ILDERow surf = oss.LDE.GetSurfaceAt(n);
                IEditorCell cell;
                if (kind.Contains("圆锥") || kind.Equals("Conic", StringComparison.OrdinalIgnoreCase))
                {
                    cell = surf.ConicCell;
                }
                else if (kind.Contains("半径") || kind.Equals("Radius", StringComparison.OrdinalIgnoreCase))
                {
                    cell = surf.RadiusCell;
                }
                else if (kind.StartsWith("Par", StringComparison.OrdinalIgnoreCase) || kind.Contains("参数"))
                {
                    string numStr = Regex.Replace(kind, @"[^0-9]", "");
                    int pidx;
                    if (!int.TryParse(numStr, out pidx)) pidx = 1;
                    cell = surf.GetSurfaceCell(ParIndexToColumn(pidx));
                }
                else
                {
                    cell = surf.ThicknessCell;
                }
                cell.MakeSolveVariable();
                made.Add(n + "面" + kind);
            }

            double? pinnedEfl = null;
            if (RealOperands(oss).Count == 0)
            {
                IMFERow rsce = oss.MFE.InsertNewOperandAt(oss.MFE.NumberOfOperands + 1);
                rsce.ChangeType(MeritOperandType.RSCE);
                rsce.Weight = 1.0;

                double? efl = TryGetCardinalEfl(oss);
                if (efl.HasValue)
                {
                    IMFERow efflRow = oss.MFE.InsertNewOperandAt(oss.MFE.NumberOfOperands + 1);
                    efflRow.ChangeType(MeritOperandType.EFFL);
                    efflRow.Target = efl.Value;
                    efflRow.Weight = 1.0;
                    pinnedEfl = Math.Round(efl.Value, 4);
                }
            }

            if (RealOperands(oss).Count == 0)
            {
                return new Dictionary<string, object>
                {
                    { "error", "评价函数建不起来:让学生在 MFE 里右键>优化向导" }
                };
            }

            double before = oss.MFE.CalculateMeritFunction();
            double? eflBefore = TryGetCardinalEfl(oss);

            ILocalOptimization tool = oss.Tools.OpenLocalOptimization();
            if (tool == null)
            {
                return new Dictionary<string, object>
                {
                    { "error", "优化器打不开:Zemax 里可能已经有别的工具窗口在跑" }
                };
            }

            bool ok;
            string err;
            try
            {
                tool.RunAndWaitForCompletion();
                ok = tool.Succeeded;
                err = tool.ErrorMessage ?? "";
            }
            finally
            {
                tool.Close();
            }

            double after = oss.MFE.CalculateMeritFunction();
            double? eflAfter = TryGetCardinalEfl(oss);

            var resp = new Dictionary<string, object>
            {
                { "设为变量", made },
                { "评价函数", new Dictionary<string, object> { { "优化前", SanitizeNum(before) }, { "优化后", SanitizeNum(after) } } },
                { "成功", ok },
                { "报错", err },
                { "改完之后", ReadLdeCore(oss) }
            };
            if (pinnedEfl.HasValue)
            {
                resp["自动建的评价函数"] = "RSCE(RMS 光斑半径)+ EFFL 目标 " + pinnedEfl.Value.ToString(CultureInfo.InvariantCulture) + " mm —— 焦距不会漂";
            }
            if (eflBefore.HasValue && eflAfter.HasValue && Math.Abs(eflAfter.Value - eflBefore.Value) > 0.02 * Math.Abs(eflBefore.Value))
            {
                resp["提醒"] = string.Format(
                    CultureInfo.InvariantCulture,
                    "焦距从 {0:F2} 漂到 {1:F2} mm:评价函数里没有约束焦距的操作数(加个 EFFL 目标 100 再优化)",
                    eflBefore.Value, eflAfter.Value);
            }
            if (preSnapshot != null) resp["pre_snapshot"] = preSnapshot;
            return resp;
        }

        private static Dictionary<string, object> ScanParamCore(IOpticalSystem oss, Dictionary<string, object> p)
        {
            int n = p.ContainsKey("surface") ? Convert.ToInt32(p["surface"], CultureInfo.InvariantCulture) : 2;
            string attr = GetStr(p, "attr", "Radius");
            ILDERow s = oss.LDE.GetSurfaceAt(n);

            double orig = attr == "Thickness" ? s.Thickness
                        : attr == "SemiDiameter" ? s.SemiDiameter
                        : attr == "Conic" ? s.Conic
                        : s.Radius;

            double start = p.ContainsKey("start") && p["start"] != null
                ? Convert.ToDouble(p["start"], CultureInfo.InvariantCulture) : orig - 10.0;
            double stop = p.ContainsKey("stop") && p["stop"] != null
                ? Convert.ToDouble(p["stop"], CultureInfo.InvariantCulture) : orig + 10.0;
            double reqStep = p.ContainsKey("step") && p["step"] != null
                ? Convert.ToDouble(p["step"], CultureInfo.InvariantCulture) : 0.0;

            double minStep = Math.Max((stop - start) / 12.0, 1e-6);
            double step = reqStep > 0 ? Math.Max(reqStep, minStep) : minStep;

            var rows = new List<Dictionary<string, object>>();
            try
            {
                for (double v = start; v <= stop + 1e-9; v += step)
                {
                    if (attr == "Thickness") s.Thickness = v;
                    else if (attr == "SemiDiameter") s.SemiDiameter = v;
                    else if (attr == "Conic") s.Conic = v;
                    else s.Radius = v;

                    try
                    {
                        string spotText = RunAnalysisText(oss, AnalysisIDM.StandardSpot);
                        rows.Add(new Dictionary<string, object>
                        {
                            { "value", Math.Round(v, 4) },
                            { "spot_text", spotText }
                        });
                    }
                    catch (Exception ex)
                    {
                        rows.Add(new Dictionary<string, object>
                        {
                            { "value", Math.Round(v, 4) },
                            { "error", ex.Message }
                        });
                    }
                }
            }
            finally
            {
                if (attr == "Thickness") s.Thickness = orig;
                else if (attr == "SemiDiameter") s.SemiDiameter = orig;
                else if (attr == "Conic") s.Conic = orig;
                else s.Radius = orig;
            }

            return new Dictionary<string, object>
            {
                { "surface", n },
                { "attr", attr },
                { "start", start },
                { "stop", stop },
                { "step", step },
                { "original", orig },
                { "rows", rows }
            };
        }

        private static Dictionary<string, object> QuickFocusCore(IOpticalSystem oss)
        {
            IQuickFocus tool = oss.Tools.OpenQuickFocus();
            if (tool == null)
            {
                return new Dictionary<string, object>
                {
                    { "error", "Quick Focus 打不开:先关掉 Zemax 里开着的其它工具窗口" }
                };
            }
            bool ok;
            string err;
            try
            {
                tool.RunAndWaitForCompletion();
                ok = tool.Succeeded;
                err = tool.ErrorMessage ?? "";
            }
            finally
            {
                tool.Close();
            }
            int prevIdx = Math.Max(0, oss.LDE.NumberOfSurfaces - 2);
            double bflThick = oss.LDE.GetSurfaceAt(prevIdx).Thickness;
            return new Dictionary<string, object>
            {
                { "成功", ok },
                { "报错", err },
                { "调整面序号", prevIdx },
                { "像面前厚度_BFL", SanitizeDouble(bflThick, false) }
            };
        }

        private static double ParseOpticDouble(object val, bool isRadius)
        {
            if (val is string)
            {
                string s = ((string)val).Trim();
                string low = s.ToLowerInvariant();
                if (low == "inf" || low == "infinity" || s.Contains("无穷") || s.Contains("无限") || s == "平面")
                    return double.PositiveInfinity;
                double parsed = double.Parse(s, CultureInfo.InvariantCulture);
                if (isRadius && parsed == 0.0) return double.PositiveInfinity;
                return parsed;
            }
            double num = Convert.ToDouble(val, CultureInfo.InvariantCulture);
            if (isRadius && num == 0.0) return double.PositiveInfinity;
            return num;
        }

        private static bool GetBool(Dictionary<string, object> d, string key, bool def)
        {
            if (d == null || !d.ContainsKey(key) || d[key] == null) return def;
            try { return Convert.ToBoolean(d[key], CultureInfo.InvariantCulture); }
            catch { return def; }
        }

        private static string GetStr(Dictionary<string, object> d, string key, string def)
        {
            if (d == null || !d.ContainsKey(key) || d[key] == null) return def;
            return Convert.ToString(d[key], CultureInfo.InvariantCulture) ?? def;
        }

        private static Dictionary<string, object> GetDict(Dictionary<string, object> d, string key)
        {
            if (d == null || !d.ContainsKey(key) || d[key] == null)
                return new Dictionary<string, object>();
            return (d[key] as Dictionary<string, object>) ?? new Dictionary<string, object>();
        }

        private static IList GetList(Dictionary<string, object> d, string key)
        {
            if (d == null || !d.ContainsKey(key) || d[key] == null)
                return new ArrayList();
            return (d[key] as IList) ?? new ArrayList();
        }
    }
}
