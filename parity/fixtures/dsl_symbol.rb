task :build do
  sh "make"
end

namespace :db do
  task migrate: :env do
    run 1
  end
end

describe "Foo" do
  it "works" do
    expect(1).to eq 2
  end

  context "nested" do
    before { setup }
  end
end

class Spec
  describe Foo do
    let(:x) { 1 }
  end

  describe "Foo::Bar" do
    thing 3
  end

  task 5 do
    work
  end
end

module M
  foo "a" do
    bar
  end
end
