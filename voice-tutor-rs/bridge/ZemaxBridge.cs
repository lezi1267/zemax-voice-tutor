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
                    return RunAnalysisRawCore(EnsureSystem(), GetStr(p, "analysis", ""));
                case "read_merit":
                    return ReadMeritCore(EnsureSystem());
                case "backup":
                    return BackupCore(EnsureSystem(), GetStr(p, "path", ""));
                case "load":
                    return LoadCore(EnsureSystem(), GetStr(p, "path", ""));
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
                try { row["类型"] = s.Type.ToString(); } catch { row["类型"] = "?"; }
                try { row["注释"] = s.Comment ?? ""; } catch { row["注释"] = "?"; }
                try { row["半径"] = SanitizeDouble(s.Radius, true); } catch { row["半径"] = "?"; }
                try { row["半径是变量"] = IsSolveVar(s.RadiusCell); } catch { row["半径是变量"] = null; }
                try { row["厚度"] = SanitizeDouble(s.Thickness, false); } catch { row["厚度"] = "?"; }
                try { row["厚度是变量"] = IsSolveVar(s.ThicknessCell); } catch { row["厚度是变量"] = null; }
                try { row["材料"] = s.Material ?? ""; } catch { row["材料"] = "?"; }
                try { row["半口径"] = SanitizeDouble(s.SemiDiameter, false); } catch { row["半口径"] = "?"; }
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
                    wlist.Add(new Dictionary<string, object>
                    {
                        { "波长_um", w.Wavelength },
                        { "权重", w.Weight }
                    });
                }
                result["波长"] = wlist;
            }
            catch { }

            return result;
        }

        private static string RunAnalysisText(IOpticalSystem oss, AnalysisIDM aid)
        {
            IA_ a = oss.Analyses.New_Analysis_SettingsFirst(aid);
            string tmp = Path.Combine(Path.GetTempPath(), "zbr_" + Guid.NewGuid().ToString("N") + ".txt");
            try
            {
                a.ApplyAndWaitForCompletion();
                a.GetResults().GetTextFile(tmp);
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
            finally
            {
                try { a.Close(); } catch { }
                try { if (File.Exists(tmp)) File.Delete(tmp); } catch { }
            }
        }

        private static Dictionary<string, object> RunAnalysisRawCore(IOpticalSystem oss, string name)
        {
            AnalysisIDM aid = (AnalysisIDM)Enum.Parse(typeof(AnalysisIDM), name, true);
            string text = RunAnalysisText(oss, aid);
            return new Dictionary<string, object>
            {
                { "analysis", aid.ToString() },
                { "text", text }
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
                bool rv = false, tv = false;
                try { rv = s.RadiusCell.Solve.ToString().Trim() == "Variable"; } catch { }
                try { tv = s.ThicknessCell.Solve.ToString().Trim() == "Variable"; } catch { }
                if (rv || tv) nvar++;
            }

            return new Dictionary<string, object>
            {
                { "评价函数值", SanitizeNum(merit) },
                { "操作数", rows },
                { "变量格数", nvar },
                { "说明", rows.Count == 0 ? "评价函数值越小越好;操作数是空的说明还没建评价函数(优化向导)" : "" }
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

        private static Dictionary<string, object> EditZemaxCore(IOpticalSystem oss, Dictionary<string, object> p)
        {
            string backupPath = GetStr(p, "backup_path", "");
            if (!string.IsNullOrEmpty(backupPath))
            {
                string dir = Path.GetDirectoryName(backupPath);
                if (!string.IsNullOrEmpty(dir)) Directory.CreateDirectory(dir);
                oss.SaveAs(backupPath);
            }

            var sysd = new Dictionary<string, object>();
            var inserted = new List<int>();
            foreach (object item in GetList(p, "insert"))
            {
                int n = Convert.ToInt32(item, CultureInfo.InvariantCulture);
                oss.LDE.InsertNewSurfaceAt(n);
                inserted.Add(n);
            }
            if (inserted.Count > 0) sysd["插入面"] = inserted;

            var removed = new List<int>();
            foreach (object item in GetList(p, "remove"))
            {
                int n = Convert.ToInt32(item, CultureInfo.InvariantCulture);
                oss.LDE.RemoveSurfaceAt(n);
                removed.Add(n);
            }
            if (removed.Count > 0) sysd["删除面"] = removed;

            var edits = new List<Dictionary<string, object>>();
            foreach (object item in GetList(p, "surfaces"))
            {
                var e = item as Dictionary<string, object>;
                if (e == null) continue;
                int n = Convert.ToInt32(e["面"], CultureInfo.InvariantCulture);
                ILDERow s = oss.LDE.GetSurfaceAt(n);
                var changes = new Dictionary<string, object>();

                if (e.ContainsKey("半径") && e["半径"] != null)
                {
                    double before = s.Radius;
                    s.Radius = Convert.ToDouble(e["半径"], CultureInfo.InvariantCulture);
                    changes["半径"] = before + " → " + s.Radius;
                }
                if (e.ContainsKey("厚度") && e["厚度"] != null)
                {
                    double before = s.Thickness;
                    s.Thickness = Convert.ToDouble(e["厚度"], CultureInfo.InvariantCulture);
                    changes["厚度"] = before + " → " + s.Thickness;
                }
                if (e.ContainsKey("材料") && e["材料"] != null)
                {
                    string before = s.Material;
                    s.Material = Convert.ToString(e["材料"], CultureInfo.InvariantCulture);
                    changes["材料"] = before + " → " + s.Material;
                }
                if (e.ContainsKey("半口径") && e["半口径"] != null)
                {
                    double before = s.SemiDiameter;
                    s.SemiDiameter = Convert.ToDouble(e["半口径"], CultureInfo.InvariantCulture);
                    changes["半口径"] = before + " → " + s.SemiDiameter;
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
                edits.Add(new Dictionary<string, object> { { "面", n }, { "改动", changes } });
            }

            if (p.ContainsKey("aperture") && p["aperture"] != null)
            {
                double before = oss.SystemData.Aperture.ApertureValue;
                oss.SystemData.Aperture.ApertureValue = Convert.ToDouble(p["aperture"], CultureInfo.InvariantCulture);
                sysd["孔径值"] = before + " → " + oss.SystemData.Aperture.ApertureValue;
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

            var resp = new Dictionary<string, object>
            {
                { "改动", edits },
                { "改完之后", ReadLdeCore(oss) }
            };
            if (sysd.Count > 0) resp["系统设置改动"] = sysd;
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
            string backupPath = GetStr(p, "backup_path", "");
            if (!string.IsNullOrEmpty(backupPath))
            {
                string dir = Path.GetDirectoryName(backupPath);
                if (!string.IsNullOrEmpty(dir)) Directory.CreateDirectory(dir);
                oss.SaveAs(backupPath);
            }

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
                IEditorCell cell = kind.Contains("半径") ? surf.RadiusCell : surf.ThicknessCell;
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
            return resp;
        }

        private static Dictionary<string, object> ScanParamCore(IOpticalSystem oss, Dictionary<string, object> p)
        {
            int n = p.ContainsKey("surface") ? Convert.ToInt32(p["surface"], CultureInfo.InvariantCulture) : 2;
            string attr = GetStr(p, "attr", "Radius");
            ILDERow s = oss.LDE.GetSurfaceAt(n);

            double orig = attr == "Thickness" ? s.Thickness
                        : attr == "SemiDiameter" ? s.SemiDiameter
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
            double imgThick = oss.LDE.GetSurfaceAt(oss.LDE.NumberOfSurfaces - 1).Thickness;
            return new Dictionary<string, object>
            {
                { "成功", ok },
                { "报错", err },
                { "像面位置", SanitizeDouble(imgThick, false) }
            };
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
