class Foo < Bar
end
class Baz < Struct.new(:a, :b)
  def c = 1
end
class Q < (x ? Y : Z)
end
