# COPR's "make srpm" (SCM source, make_srpm method): psboot's source RPM, see packaging/rpm/srpm.sh.
srpm:
	dnf -y -q install git-core cargo rust-src curl rpm-build
	git config --global --add safe.directory '*'
	sh packaging/rpm/srpm.sh $(outdir)
