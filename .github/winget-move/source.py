"""A winget source on this computer (the REST interface of winget, as little of it as this test needs).

It offers the zip of 1.0.1; while the file `newer` exists beside it, a newer version that is the .msi as well.
"""
import http.server, json, pathlib, ssl, sys

HERE = pathlib.Path(__file__).parent
ID = "adramelech.MyXterm"
RELEASE = "https://github.com/adramelech/MyXterm/releases/download/"


def installer(d):
    t = {}
    for line in (HERE / d / f"{ID}.installer.yaml").read_text(encoding="utf-8").splitlines():
        k, _, v = line.strip().removeprefix("- ").partition(": ")
        t[k] = v.strip().strip("'")
    i = {"Architecture": "x64", "InstallerUrl": t["InstallerUrl"], "InstallerSha256": t["InstallerSha256"], "InstallerType": t["InstallerType"]}
    if t["InstallerType"] == "zip":
        i |= {"NestedInstallerType": "portable", "NestedInstallerFiles": [
            {"RelativeFilePath": t["RelativeFilePath"], "PortableCommandAlias": "myxterm"}]}
    else:
        i |= {"Scope": "machine", "ProductCode": t["ProductCode"], "UpgradeBehavior": "install",
              "AppsAndFeaturesEntries": [{"UpgradeCode": t["UpgradeCode"]} | ({"DisplayVersion": t["DisplayVersion"]} if "DisplayVersion" in t else {})]}
    return t["PackageVersion"], i


def versions():
    dirs = ["zip101"] + ([(HERE / "newer").read_text().strip()] if (HERE / "newer").exists() else [])
    return [installer(d) for d in dirs]


class H(http.server.BaseHTTPRequestHandler):
    def say(self, data):
        body = json.dumps({"Data": data}).encode()
        self.send_response(200)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    def do_GET(self):
        if self.path.startswith("/information"):
            return self.say({"SourceIdentifier": "myxterm-test", "ServerSupportedVersions": ["1.0.0", "1.1.0", "1.4.0"]})
        locale = {"PackageLocale": "en-US", "Publisher": "Pavel Stegnii", "PackageName": "MyXterm", "License": "Apache-2.0", "ShortDescription": "Test"}
        self.say({"PackageIdentifier": ID, "Versions": [
            {"PackageVersion": v, "DefaultLocale": locale, "Installers": [i]} for v, i in versions()]})

    def do_POST(self):
        self.rfile.read(int(self.headers.get("Content-Length", 0)))
        self.say([{"PackageIdentifier": ID, "PackageName": "MyXterm", "Publisher": "Pavel Stegnii", "Versions": [
            {"PackageVersion": v, "ProductCodes": [i["ProductCode"].lower()] if "ProductCode" in i else []} for v, i in versions()]}])


s = http.server.ThreadingHTTPServer(("127.0.0.1", 8443), H)
c = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
c.load_cert_chain(sys.argv[1], sys.argv[2])
s.socket = c.wrap_socket(s.socket, server_side=True)
s.serve_forever()
