class A
  def one(items)
    items.select { |item| item.valid? && item.size > 3 }.map(&:name)
  end

  def two(items)
    items.select { |item| item.valid? && item.size > 3 }.map(&:name)
  end
end
