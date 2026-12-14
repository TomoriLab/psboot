fn main() {
    psboot::screen();
    psboot::modules::autoload();
    psboot::run("psboot", psboot::builtin())
}
