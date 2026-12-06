X = Class.new do
  def y
    1
  end
  foo 2
end
Struct.new(:a)
Y = Struct.new(:a) do
  def b = 3
end
