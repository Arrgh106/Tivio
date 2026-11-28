# Unraid template

`tivio-aio.xml` is the Unraid Docker template of the All-in-One image
(`ghcr.io/arrgh106/tivio-aio`). User documentation:
<https://arrgh106.github.io/Tivio/install/all-in-one/>.

Install without Community Applications: paste
`https://raw.githubusercontent.com/Arrgh106/Tivio/main/unraid/tivio-aio.xml`
into the template field of Docker, Add Container.

Decisions in the template: `/config` defaults to
`/mnt/cache/appdata/tivio-aio` (cache path, not the FUSE `/mnt/user`; not
`tivio`, which a Compose checkout often uses); `--stop-timeout 60` so Postgres
can shut down cleanly; one port (container 80, host 8080) for proxy mode;
no secrets or secret-like defaults (keys are generated into
`/config/secrets.env`). HTTPS mode (ports 80/443) is documented, not templated.

## Getting listed in Community Applications

The maintainer does these steps (they need an account and cannot be scripted):

1. **Template repository.** Community Applications reads templates from a
   GitHub repository. Either submit this repository (the `unraid/` folder is
   found) or, as many authors do, create a small repository such as
   `Arrgh106/unraid-templates` that holds `tivio-aio.xml`. If you move the
   file, update `<TemplateURL>` in it. `<Icon>` and `<TemplateURL>` must be
   raw URLs on the default branch.
2. **Support thread.** Create a thread in the Unraid forum, section Docker
   Containers, for Tivio (what it is, link to the docs, how to report
   problems). Then change `<Support>` in the template from the GitHub issues
   page to the thread URL (CA expects a forum thread).
3. **Submit.** Use the Community Applications submission form (linked from
   the CA thread "Application Submission" in the forum, or ask via the CA
   moderators): give the repository URL and the support thread. Moderators
   review the template; fix what they ask for and push to `main`.
4. **After listing**, changes to the XML in the repository reach users
   automatically. The image tag is `latest`; the publishing workflow
   (`publish-aio.yml`) moves it after a green Validate run on `main`.

Check before submitting: the XML parses
(`python -c "import xml.dom.minidom,sys;xml.dom.minidom.parse(sys.argv[1])" unraid/tivio-aio.xml`),
the icon URL (`.github/assets/tivio-icon.png`) opens, the forum links above
still match the pinned Community Applications thread (they may have moved), and an install from the raw template URL on a clean
Unraid works.
